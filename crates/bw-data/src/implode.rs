//! PKWARE DCL "implode" decompressor (MPQ compression flag 0x08).
//! The length/distance decode tables are mechanically converted from the
//! switch statements in third_party/openbw/data_loading.h ().

pub struct Bits<'a> {
    src: &'a [u8],
    pos: usize,
    data: u64,
    n: u32,
    pub overrun: bool,
}

impl<'a> Bits<'a> {
    fn new(src: &'a [u8]) -> Self {
        Bits { src, pos: 0, data: 0, n: 0, overrun: false }
    }
    #[inline]
    fn bits(&mut self, k: u32) -> u32 {
        while self.n < k {
            let b = match self.src.get(self.pos) {
                Some(b) => *b,
                None => {
                    self.overrun = true;
                    0
                }
            };
            self.pos += 1;
            self.data |= (b as u64) << self.n;
            self.n += 8;
        }
        let r = (self.data & ((1u64 << k) - 1)) as u32;
        self.data >>= k;
        self.n -= k;
        r
    }
}

fn get_length(r: &mut Bits) -> i32 {
match r.bits(2) {
3 => 1,
0 => match r.bits(2) {
3 => 6,
0 => match r.bits(6) {
3 => 22,
7 => 23,
11 => 24,
15 => 25,
19 => 26,
23 => 27,
27 => 28,
31 => 29,
35 => 30,
39 => 31,
43 => 32,
47 => 33,
51 => 34,
55 => 35,
59 => 36,
63 => 37,
0 => 262 + 8 * r.bits(5) as i32,
1 => if r.bits(1) != 0 { 54 } else { 38 },
2 => 70 + 16 * r.bits(2) as i32,
4 => 134 + 8 * r.bits(4) as i32,
5 => if r.bits(1) != 0 { 55 } else { 39 },
6 => 71 + 16 * r.bits(2) as i32,
8 => 263 + 8 * r.bits(5) as i32,
9 => if r.bits(1) != 0 { 56 } else { 40 },
10 => 72 + 16 * r.bits(2) as i32,
12 => 135 + 8 * r.bits(4) as i32,
13 => if r.bits(1) != 0 { 57 } else { 41 },
14 => 73 + 16 * r.bits(2) as i32,
16 => 264 + 8 * r.bits(5) as i32,
17 => if r.bits(1) != 0 { 58 } else { 42 },
18 => 74 + 16 * r.bits(2) as i32,
20 => 136 + 8 * r.bits(4) as i32,
21 => if r.bits(1) != 0 { 59 } else { 43 },
22 => 75 + 16 * r.bits(2) as i32,
24 => 265 + 8 * r.bits(5) as i32,
25 => if r.bits(1) != 0 { 60 } else { 44 },
26 => 76 + 16 * r.bits(2) as i32,
28 => 137 + 8 * r.bits(4) as i32,
29 => if r.bits(1) != 0 { 61 } else { 45 },
30 => 77 + 16 * r.bits(2) as i32,
32 => 266 + 8 * r.bits(5) as i32,
33 => if r.bits(1) != 0 { 62 } else { 46 },
34 => 78 + 16 * r.bits(2) as i32,
36 => 138 + 8 * r.bits(4) as i32,
37 => if r.bits(1) != 0 { 63 } else { 47 },
38 => 79 + 16 * r.bits(2) as i32,
40 => 267 + 8 * r.bits(5) as i32,
41 => if r.bits(1) != 0 { 64 } else { 48 },
42 => 80 + 16 * r.bits(2) as i32,
44 => 139 + 8 * r.bits(4) as i32,
45 => if r.bits(1) != 0 { 65 } else { 49 },
46 => 81 + 16 * r.bits(2) as i32,
48 => 268 + 8 * r.bits(5) as i32,
49 => if r.bits(1) != 0 { 66 } else { 50 },
50 => 82 + 16 * r.bits(2) as i32,
52 => 140 + 8 * r.bits(4) as i32,
53 => if r.bits(1) != 0 { 67 } else { 51 },
54 => 83 + 16 * r.bits(2) as i32,
56 => 269 + 8 * r.bits(5) as i32,
57 => if r.bits(1) != 0 { 68 } else { 52 },
58 => 84 + 16 * r.bits(2) as i32,
60 => 141 + 8 * r.bits(4) as i32,
61 => if r.bits(1) != 0 { 69 } else { 53 },
62 => 85 + 16 * r.bits(2) as i32,
_ => -1,
},
1 => match r.bits(1) {
1 => 7,
0 => if r.bits(1) != 0 { 9 } else { 8 },
_ => -1,
},
2 => match r.bits(3) {
1 => 10,
3 => 11,
5 => 12,
7 => 13,
0 => if r.bits(1) != 0 { 18 } else { 14 },
2 => if r.bits(1) != 0 { 19 } else { 15 },
4 => if r.bits(1) != 0 { 20 } else { 16 },
6 => if r.bits(1) != 0 { 21 } else { 17 },
_ => -1,
},
_ => -1,
},
1 => if r.bits(1) != 0 { 0 } else { 2 },
2 => match r.bits(1) {
1 => 3,
0 => if r.bits(1) != 0 { 4 } else { 5 },
_ => -1,
},
_ => -1,
}
}

fn get_distance(r: &mut Bits) -> i32 {
match r.bits(2) {
3 => 0,
0 => match r.bits(5) {
1 => 39,
2 => 47,
3 => 31,
5 => 35,
6 => 43,
7 => 27,
9 => 37,
10 => 45,
11 => 29,
13 => 33,
14 => 41,
15 => 25,
17 => 38,
18 => 46,
19 => 30,
21 => 34,
22 => 42,
23 => 26,
25 => 36,
26 => 44,
27 => 28,
29 => 32,
30 => 40,
31 => 24,
0 => if r.bits(1) != 0 { 62 } else { 63 },
4 => if r.bits(1) != 0 { 54 } else { 55 },
8 => if r.bits(1) != 0 { 58 } else { 59 },
12 => if r.bits(1) != 0 { 50 } else { 51 },
16 => if r.bits(1) != 0 { 60 } else { 61 },
20 => if r.bits(1) != 0 { 52 } else { 53 },
24 => if r.bits(1) != 0 { 56 } else { 57 },
28 => if r.bits(1) != 0 { 48 } else { 49 },
_ => -1,
},
1 => match r.bits(2) {
1 => 2,
3 => 1,
0 => if r.bits(1) != 0 { 5 } else { 6 },
2 => if r.bits(1) != 0 { 3 } else { 4 },
_ => -1,
},
2 => match r.bits(4) {
1 => 14,
2 => 18,
3 => 10,
4 => 20,
5 => 12,
6 => 16,
7 => 8,
8 => 21,
9 => 13,
10 => 17,
11 => 9,
12 => 19,
13 => 11,
14 => 15,
15 => 7,
0 => if r.bits(1) != 0 { 22 } else { 23 },
_ => -1,
},
_ => -1,
}
}

pub fn explode(input: &[u8], out_size: usize) -> Result<Vec<u8>, String> {
    let mut r = Bits::new(input);
    let ty = r.bits(8);
    let distance_bits = r.bits(8);
    if distance_bits != 4 && distance_bits != 5 && distance_bits != 6 {
        return Err(format!("implode: invalid distance bits {distance_bits}"));
    }
    if ty != 0 {
        return Err(format!("implode: type {ty} not supported"));
    }
    let mut out = vec![0u8; out_size];
    let mut out_pos = 0usize;
    while out_pos != out_size {
        if r.overrun {
            return Err("implode: read past end of input".into());
        }
        if r.bits(1) != 0 {
            let l = get_length(&mut r);
            if l < 0 {
                return Err("implode: invalid length code".into());
            }
            let mut len = 2 + l as usize;
            if len == 519 {
                return Err("implode: eof marker found too early".into());
            }
            let d = get_distance(&mut r);
            if d < 0 {
                return Err("implode: invalid distance code".into());
            }
            let distance = if len == 2 {
                ((d as usize) << 2) | r.bits(2) as usize
            } else {
                ((d as usize) << distance_bits) | r.bits(distance_bits) as usize
            };
            // Same clamping behaviour as openbw's decompress().
            let src_pos = out_pos.wrapping_sub(1).wrapping_sub(distance);
            if src_pos > out_size {
                len = 0;
            }
            if src_pos.wrapping_add(len) > out_size {
                len = out_size.wrapping_sub(src_pos);
            }
            if out_pos + len > out_size {
                len = out_size - out_pos;
            }
            for i in 0..len {
                out[out_pos + i] = out[src_pos + i];
            }
            out_pos += len;
        } else {
            out[out_pos] = r.bits(8) as u8;
            out_pos += 1;
        }
    }
    Ok(out)
}
