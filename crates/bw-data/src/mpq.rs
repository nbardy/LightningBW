//! MPQ v1 reader (hash/block tables, encryption, implode + zlib sectors).
//! Logic ported from third_party/openbw/data_loading.h.

use crate::implode;
use anyhow::{anyhow, bail, Result};
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

fn crypt_table() -> &'static [u32; 256 * 5] {
    static T: OnceLock<[u32; 256 * 5]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256 * 5];
        let mut n: u32 = 0x100001;
        let mut next = || {
            n = (n.wrapping_mul(125).wrapping_add(3)) % 0x2aaaab;
            n & 0xffff
        };
        for i in 0..256 {
            for i2 in 0..5 {
                let hi = next() << 16;
                t[256 * i2 + i] = hi | next();
            }
        }
        t
    })
}

pub fn string_hash(s: &str, n: usize) -> u32 {
    let t = crypt_table();
    let mut r: u32 = 0x7FED7FED;
    let mut add: u32 = 0xeeeeeeee;
    for b in s.bytes() {
        let c = match b {
            b'/' => b'\\',
            b'a'..=b'z' => b - 32,
            _ => b,
        } as u32;
        r = r.wrapping_add(add) ^ t[256 * n + c as usize];
        add = add.wrapping_mul(33).wrapping_add(c).wrapping_add(r).wrapping_add(3);
    }
    r
}

/// Decrypt whole u32 words in place; a trailing partial word is left raw (as openbw does).
fn decrypt(data: &mut [u8], mut key: u32) {
    let t = crypt_table();
    let mut add: u32 = 0xeeeeeeee;
    for w in data.chunks_exact_mut(4) {
        let d = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        add = add.wrapping_add(t[(key & 0xff) as usize + 1024]);
        let v = d ^ key.wrapping_add(add);
        add = add.wrapping_mul(33).wrapping_add(v).wrapping_add(3);
        key = ((!key << 21).wrapping_add(0x11111111)) | (key >> 11);
        w.copy_from_slice(&v.to_le_bytes());
    }
}

#[derive(Clone, Copy)]
struct Hash {
    h1: u32,
    h2: u32,
    block: u32,
}
#[derive(Clone, Copy)]
struct Block {
    offset: u32,
    csize: u32,
    size: u32,
    flags: u32,
}

const F_IMPLODE: u32 = 0x100;
const F_COMPRESS: u32 = 0x200;
const F_ENCRYPT: u32 = 0x10000;
const F_FIXKEY: u32 = 0x20000;
const F_SINGLE: u32 = 0x1000000;
const F_CRC: u32 = 0x4000000;

pub struct Mpq {
    data: Vec<u8>,
    base: usize,
    sector_size: usize,
    hashes: Vec<Hash>,
    blocks: Vec<Block>,
}

fn u32at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| anyhow!("mpq: read past end at {o:#x}"))
}

impl Mpq {
    pub fn open(path: impl AsRef<Path>) -> Result<Mpq> {
        let p = path.as_ref();
        let data = std::fs::read(p).map_err(|e| anyhow!("{}: {e}", p.display()))?;
        Mpq::from_bytes(data).map_err(|e| anyhow!("{}: {e}", p.display()))
    }

    /// Finds the "MPQ\x1a" header at any 512-byte boundary (maps often carry a preamble).
    pub fn from_bytes(data: Vec<u8>) -> Result<Mpq> {
        let base = (0..data.len().saturating_sub(32))
            .step_by(512)
            .find(|&o| &data[o..o + 4] == b"MPQ\x1a")
            .ok_or_else(|| anyhow!("not an mpq archive (no header)"))?;
        let h = &data[base..];
        let block_shift = u16::from_le_bytes([h[14], h[15]]) as u32;
        let sector_size = 512usize << block_shift;
        let ht_off = u32at(h, 16)? as usize;
        let bt_off = u32at(h, 20)? as usize;
        let mut ht_n = u32at(h, 24)? as usize;
        let mut bt_n = u32at(h, 28)? as usize;
        // Some maps (e.g. Jade, ElectricCircuit) carry a garbage hash-table count as copy
        // protection. Recover: the hash table is a power-of-two entry count that ends where
        // the block table starts; the block count is whatever fits before end of file.
        if ht_off + 16 * ht_n > h.len() || !ht_n.is_power_of_two() {
            let n = bt_off.saturating_sub(ht_off) / 16;
            if n.is_power_of_two() {
                ht_n = n;
            }
        }
        if bt_off + 16 * bt_n > h.len() {
            bt_n = h.len().saturating_sub(bt_off) / 16;
        }

        let mut hb = h
            .get(ht_off..ht_off + 16 * ht_n)
            .ok_or_else(|| anyhow!("mpq: hash table out of range"))?
            .to_vec();
        decrypt(&mut hb, string_hash("(hash table)", 3));
        let hashes = hb
            .chunks_exact(16)
            .map(|c| Hash {
                h1: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                h2: u32::from_le_bytes(c[4..8].try_into().unwrap()),
                block: u32::from_le_bytes(c[12..16].try_into().unwrap()),
            })
            .collect();
        let mut bb = h
            .get(bt_off..bt_off + 16 * bt_n)
            .ok_or_else(|| anyhow!("mpq: block table out of range"))?
            .to_vec();
        decrypt(&mut bb, string_hash("(block table)", 3));
        let blocks = bb
            .chunks_exact(16)
            .map(|c| Block {
                offset: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                csize: u32::from_le_bytes(c[4..8].try_into().unwrap()),
                size: u32::from_le_bytes(c[8..12].try_into().unwrap()),
                flags: u32::from_le_bytes(c[12..16].try_into().unwrap()),
            })
            .collect();
        Ok(Mpq { data, base, sector_size, hashes, blocks })
    }

    fn find(&self, name: &str) -> Option<Block> {
        let n = self.hashes.len();
        if n == 0 {
            return None;
        }
        let (h0, h1, h2) = (string_hash(name, 0), string_hash(name, 1), string_hash(name, 2));
        let start = h0 as usize % n;
        let mut i = start;
        loop {
            let e = self.hashes[i];
            if e.block == 0xffff_ffff {
                return None;
            }
            if e.h1 == h1 && e.h2 == h2 && e.block != 0xffff_fffe {
                return self.blocks.get(e.block as usize).copied();
            }
            i = (i + 1) % n;
            if i == start {
                return None;
            }
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let be = self.find(name).ok_or_else(|| anyhow!("mpq: {name}: no such file"))?;
        self.read_block(name, be).map_err(|e| anyhow!("mpq: {name}: {e}"))
    }

    fn read_block(&self, name: &str, be: Block) -> Result<Vec<u8>> {
        let base = name.rsplit(['/', '\\']).next().unwrap();
        let mut key = string_hash(base, 3);
        if be.flags & F_FIXKEY != 0 {
            key = key.wrapping_add(be.offset) ^ be.size;
        }
        if be.flags & F_SINGLE != 0 {
            bail!("single-unit files unsupported (flags {:#x})", be.flags);
        }
        let start = self.base + be.offset as usize;
        let raw = self
            .data
            .get(start..start + be.csize as usize)
            .ok_or_else(|| anyhow!("block out of range"))?;
        let size = be.size as usize;
        if be.flags & (F_IMPLODE | F_COMPRESS) == 0 {
            // Stored uncompressed (encryption of such files is not used by BW data).
            if be.flags & F_ENCRYPT != 0 {
                bail!("encrypted uncompressed file unsupported");
            }
            return Ok(raw[..size.min(raw.len())].to_vec());
        }
        let nsec = size.div_ceil(self.sector_size);
        let ntab = nsec + 1 + (be.flags & F_CRC != 0) as usize;
        let mut tab = raw
            .get(..4 * ntab)
            .ok_or_else(|| anyhow!("sector table out of range"))?
            .to_vec();
        if be.flags & F_ENCRYPT != 0 {
            decrypt(&mut tab, key.wrapping_sub(1));
        }
        let offs: Vec<usize> = tab
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize)
            .collect();
        let mut out = Vec::with_capacity(size);
        for s in 0..nsec {
            let (a, b) = (offs[s], offs[s + 1]);
            let mut sec = raw.get(a..b).ok_or_else(|| anyhow!("sector {s} out of range"))?.to_vec();
            if be.flags & F_ENCRYPT != 0 {
                decrypt(&mut sec, key.wrapping_add(s as u32));
            }
            let want = if s == nsec - 1 { size - s * self.sector_size } else { self.sector_size };
            if sec.len() == want {
                out.extend_from_slice(&sec);
                continue;
            }
            if be.flags & F_COMPRESS != 0 {
                let mask = sec[0];
                let body = &sec[1..];
                match mask {
                    0x08 => out.extend(implode::explode(body, want).map_err(|e| anyhow!(e))?),
                    0x02 => {
                        let mut v = Vec::with_capacity(want);
                        flate2::read::ZlibDecoder::new(body).read_to_end(&mut v)?;
                        if v.len() != want {
                            bail!("zlib sector {s}: got {} want {want}", v.len());
                        }
                        out.extend(v);
                    }
                    m => bail!("unsupported sector compression mask {m:#x}"),
                }
            } else {
                out.extend(implode::explode(&sec, want).map_err(|e| anyhow!(e))?);
            }
        }
        Ok(out)
    }
}

/// The three 1.16.1 archives, searched Patch_rt, BrooDat, StarDat (same order as openbw).
pub struct DataFiles(Vec<Mpq>);

impl DataFiles {
    pub fn open(dir: impl AsRef<Path>) -> Result<DataFiles> {
        let d = dir.as_ref();
        Ok(DataFiles(vec![
            Mpq::open(d.join("Patch_rt.mpq"))?,
            Mpq::open(d.join("BrooDat.mpq"))?,
            Mpq::open(d.join("StarDat.mpq"))?,
        ]))
    }
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        for m in &self.0 {
            if m.contains(name) {
                return m.read(name);
            }
        }
        bail!("data files: {name}: file not found")
    }
}
