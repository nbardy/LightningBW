//! iscript.bin compiled to one flat instruction stream, as openbw's load_iscript_bin does:
//! unreachable bytes are dropped, jumps/branches are rewritten to absolute indices into
//! `program` (index 0 is a null pc), `goto`s that fall into already-decoded code are kept.
//! Opcode numbers are the raw bytecode values (0 = playfram ... 0x44 = dogrddamage);
//! operands follow the opcode word inline.

use anyhow::{bail, Result};
use std::collections::HashMap;

/// Operand layout per opcode, openbw notation: sN = signed N bytes, N = unsigned N bytes,
/// v = count byte + count u16s, j = jump target, b = branch target, e = ends the block.
const INS: [&str; 69] = [
    "2",
    "2",
    "s1",
    "s1",
    "s1s1",
    "1",
    "11",
    "j",
    "211",
    "211",
    "2",
    "2",
    "",
    "211",
    "211",
    "2s1s1",
    "211",
    "211",
    "2",
    "211",
    "211",
    "21",
    "e",
    "1",
    "2",
    "v",
    "22",
    "",
    "v",
    "",
    "1b",
    "1",
    "1",
    "",
    "1",
    "1",
    "1",
    "1",
    "",
    "",
    "1",
    "1",
    "",
    "1",
    "1",
    "",
    "",
    "",
    "",
    "1",
    "",
    "",
    "1",
    "b",
    "",
    "2",
    "1",
    "b",
    "2b",
    "22b",
    "22b",
    "11",
    "",
    "b",
    "2",
    "1",
    "211",
    "",
    "",
];
const OPC_GOTO: i32 = 7;

pub struct Iscript {
    /// Flat instruction stream. `program[0]` is the null pc.
    pub program: Vec<i32>,
    /// Indexed by iscript id: (first index into `anim_pc`, animation count); count 0 = no such script.
    pub scripts: Vec<[u32; 2]>,
    /// Entry pc per animation (0 = animation absent), grouped per script.
    pub anim_pc: Vec<u32>,
}

struct Rd<'a>(&'a [u8], usize);
impl Rd<'_> {
    fn u8(&mut self) -> Result<u8> {
        let v = *self.0.get(self.1).ok_or_else(|| anyhow::anyhow!("iscript: read past end"))?;
        self.1 += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(self.u8()? as u16 | (self.u8()? as u16) << 8)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(self.u16()? as u32 | (self.u16()? as u32) << 16)
    }
}

struct Dec<'a> {
    d: &'a [u8],
    program: Vec<i32>,
    map: HashMap<usize, usize>,
}

impl Dec<'_> {
    fn decode(&mut self, initial: usize, branches: &mut Vec<(usize, usize)>) -> Result<usize> {
        if initial == 0 {
            bail!("iscript: attempt to decode instruction at null address");
        }
        if let Some(&pc) = self.map.get(&initial) {
            return Ok(pc);
        }
        let initial_pc = self.program.len();
        self.map.insert(initial, initial_pc);
        let mut r = Rd(self.d, initial);
        loop {
            let pc = self.program.len();
            let cur = r.1;
            if cur != initial {
                if let Some(&t) = self.map.get(&cur) {
                    self.program.push(OPC_GOTO);
                    self.program.push(t as i32);
                    break;
                }
                self.map.insert(cur, pc);
            }
            let op = r.u8()? as usize;
            if op >= INS.len() {
                bail!("iscript load: at {cur:#06x}: invalid instruction {op}");
            }
            self.program.push(op as i32);
            let mut done = false;
            let mut it = INS[op].bytes();
            while let Some(c) = it.next() {
                match c {
                    b's' => match it.next() {
                        Some(b'1') => self.program.push(r.u8()? as i8 as i32),
                        _ => self.program.push(r.u16()? as i16 as i32),
                    },
                    b'1' => self.program.push(r.u8()? as i32),
                    b'2' => self.program.push(r.u16()? as i32),
                    b'v' => {
                        let n = r.u8()?;
                        self.program.push(n as i32);
                        for _ in 0..n {
                            self.program.push(r.u16()? as i32);
                        }
                    }
                    b'j' => {
                        let a = r.u16()? as usize;
                        if let Some(&t) = self.map.get(&a) {
                            self.program.push(t as i32);
                            done = true;
                        } else {
                            // Inline the target: drop the goto word and keep decoding there.
                            self.program.pop();
                            r.1 = a;
                        }
                    }
                    b'b' => {
                        let a = r.u16()? as usize;
                        branches.push((a, self.program.len()));
                        self.program.push(0);
                    }
                    b'e' => done = true,
                    _ => unreachable!(),
                }
            }
            if done {
                break;
            }
        }
        Ok(initial_pc)
    }
}

pub fn parse(d: &[u8]) -> Result<Iscript> {
    let mut base = Rd(d, 0);
    let list = base.u32()? as usize;
    let mut ids = Rd(d, list);
    let mut dec = Dec { d, program: vec![0], map: HashMap::new() };
    let mut per_script: Vec<(usize, Vec<u32>)> = Vec::new();
    // openbw keys scripts in a map by id and decodes with one shared decode_map per script id.
    while ids.1 < d.len() {
        let id = ids.u16()? as i16;
        if id == -1 {
            break;
        }
        let addr = ids.u16()? as usize;
        let mut sr = Rd(d, addr);
        sr.u32()?; // signature
        let highest = sr.u32()? as usize;
        let n = (highest + 2) & !1;
        dec.map.clear();
        let mut pcs = Vec::with_capacity(n);
        for _ in 0..n {
            let a = sr.u16()? as usize;
            if a == 0 {
                pcs.push(0);
                continue;
            }
            let mut branches = Vec::new();
            let pc = dec.decode(a, &mut branches)?;
            let mut q = 0;
            while q < branches.len() {
                let (addr, slot) = branches[q];
                q += 1;
                let t = dec.decode(addr, &mut branches)?;
                dec.program[slot] = t as i32;
            }
            pcs.push(pc as u32);
        }
        per_script.push((id as usize, pcs));
    }
    let max_id = per_script.iter().map(|s| s.0).max().unwrap_or(0);
    let mut scripts = vec![[0u32; 2]; max_id + 1];
    let mut anim_pc = Vec::new();
    for (id, pcs) in per_script {
        scripts[id] = [anim_pc.len() as u32, pcs.len() as u32];
        anim_pc.extend(pcs);
    }
    Ok(Iscript { program: dec.program, scripts, anim_pc })
}

pub const ANIM_WALKING: usize = 11;
const OPC_END: i32 = 22;
const OPC_RETURN: i32 = 54;
const OPC_SETFLSPEED: i32 = 55;
const OPC_MOVE: i32 = 41;

impl Iscript {
    /// Speed (fp8 px/frame) from the first `setflspeed` or `move` found by linear scan of `anim` of script `id`.
    /// Ground units have flingy.dat top_speed 1 / movement_type 2: their real speed lives here.
    pub fn flspeed(&self, id: usize, anim: usize) -> Option<i32> {
        let [start, n] = *self.scripts.get(id)?;
        if anim as u32 >= n {
            return None;
        }
        let mut pc = *self.anim_pc.get(start as usize + anim)? as usize;
        while pc != 0 && pc < self.program.len() {
            let op = self.program[pc];
            match op {
                OPC_SETFLSPEED => return self.program.get(pc + 1).copied(),
                // `move N` sets the next-frame speed to N whole pixels (openbw: fp8::integer(N)).
                OPC_MOVE => return self.program.get(pc + 1).map(|n| n * 256),
                OPC_END | OPC_GOTO | OPC_RETURN => return None,
                _ => {}
            }
            let mut len = 1;
            let mut it = INS[op as usize].bytes();
            while let Some(c) = it.next() {
                match c {
                    b's' => {
                        it.next();
                        len += 1;
                    }
                    b'1' | b'2' | b'j' | b'b' => len += 1,
                    b'v' => len += 1 + self.program[pc + len] as usize,
                    _ => {}
                }
            }
            pc += len;
        }
        None
    }
}

impl Iscript {
    /// Length in words of the instruction at `pc` (opcode word plus inline operands).
    pub fn ins_len(&self, pc: usize) -> usize {
        let op = self.program[pc] as usize;
        let mut len = 1;
        let mut it = INS[op].bytes();
        while let Some(c) = it.next() {
            match c {
                b's' => {
                    it.next();
                    len += 1;
                }
                b'1' | b'2' | b'j' | b'b' => len += 1,
                b'v' => len += 1 + self.program[pc + len] as usize,
                _ => {}
            }
        }
        len
    }
}
