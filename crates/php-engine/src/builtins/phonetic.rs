//! ext/standard/soundex.c and metaphone.c.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn s(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(v) => vm.zval_to_bytes_silent(&v),
        None => Vec::new(),
    }
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

const SOUNDEX_TABLE: [u8; 26] = [
    0, b'1', b'2', b'3', 0, b'1', b'2', 0, 0, b'2', b'2', b'4', b'5', b'5', 0, b'1', b'2', b'6',
    b'2', b'3', 0, b'1', 0, b'2', 0, b'2',
];

fn soundex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(vm, args, 0);
    let mut out = Vec::with_capacity(4);
    let mut last: i32 = -1;
    for &c in &st {
        let code = c.to_ascii_uppercase();
        if code.is_ascii_uppercase() {
            if out.is_empty() {
                out.push(code);
                last = SOUNDEX_TABLE[(code - b'A') as usize] as i32;
            } else {
                let code = SOUNDEX_TABLE[(code - b'A') as usize] as i32;
                if code != last {
                    if code != 0 {
                        out.push(code as u8);
                    }
                    last = code;
                }
            }
            if out.len() == 4 {
                break;
            }
        }
    }
    while out.len() < 4 {
        out.push(b'0');
    }
    zs(out)
}

/// metaphone.c's metachar.h tables.
const CODES: [u8; 26] = [
    1, 16, 4, 16, 9, 2, 4, 16, 9, 2, 0, 2, 2, 2, 1, 4, 0, 2, 4, 4, 1, 0, 0, 0, 8, 0,
];

fn encode(c: u8) -> u8 {
    if c.is_ascii_alphabetic() {
        CODES[(c.to_ascii_uppercase() - b'A') as usize]
    } else {
        0
    }
}

fn isvowel(c: u8) -> bool {
    encode(c) & 1 != 0
}
fn makesoft(c: u8) -> bool {
    encode(c) & 8 != 0
}
fn noghtof(c: u8) -> bool {
    encode(c) & 16 != 0
}
fn affecth(c: u8) -> bool {
    encode(c) & 4 != 0
}

struct Meta<'a> {
    w: &'a [u8],
    w_idx: usize,
    out: Vec<u8>,
    max: i64,
}

impl Meta<'_> {
    fn at(&self, i: usize) -> u8 {
        self.w.get(i).copied().unwrap_or(0)
    }
    fn raw_curr(&self) -> u8 {
        self.at(self.w_idx)
    }
    fn next(&self) -> u8 {
        self.at(self.w_idx + 1).to_ascii_uppercase()
    }
    fn after_next(&self) -> u8 {
        if self.at(self.w_idx + 1) != 0 {
            self.at(self.w_idx + 2).to_ascii_uppercase()
        } else {
            0
        }
    }
    fn prev(&self) -> u8 {
        self.back(1)
    }
    fn back(&self, n: usize) -> u8 {
        if self.w_idx >= n {
            self.at(self.w_idx - n).to_ascii_uppercase()
        } else {
            0
        }
    }
    fn ahead(&self, n: usize) -> u8 {
        // `Lookahead`: scan forward until NUL or n bytes, then read that byte
        let mut idx = 0;
        while self.at(self.w_idx + idx) != 0 && idx < n {
            idx += 1;
        }
        self.at(self.w_idx + idx).to_ascii_uppercase()
    }
    fn phonize(&mut self, c: u8) {
        self.out.push(c);
    }
    fn full(&self) -> bool {
        self.max != 0 && self.out.len() as i64 >= self.max
    }
}

fn metaphone_of(word: &[u8], max: i64) -> Vec<u8> {
    let mut m = Meta {
        w: word,
        w_idx: 0,
        out: Vec::new(),
        max,
    };
    // the first phoneme is handled specially
    loop {
        let c = m.raw_curr();
        if c.is_ascii_alphabetic() {
            break;
        }
        if c == 0 {
            return m.out;
        }
        m.w_idx += 1;
    }
    match m.raw_curr().to_ascii_uppercase() {
        b'A' => {
            if m.next() == b'E' {
                m.phonize(b'E');
                m.w_idx += 2;
            } else {
                m.phonize(b'A');
                m.w_idx += 1;
            }
        }
        b'G' | b'K' | b'P' => {
            if m.next() == b'N' {
                m.phonize(b'N');
                m.w_idx += 2;
            }
        }
        b'W' => {
            let n = m.next();
            if n == b'R' {
                m.phonize(b'R');
                m.w_idx += 2;
            } else if n == b'H' || isvowel(n) {
                m.phonize(b'W');
                m.w_idx += 2;
            }
        }
        b'X' => {
            m.phonize(b'S');
            m.w_idx += 1;
        }
        c @ (b'E' | b'I' | b'O' | b'U') => {
            m.phonize(c);
            m.w_idx += 1;
        }
        _ => {}
    }

    while m.raw_curr() != 0 && !m.full() {
        let mut skip = 0usize;
        let raw = m.raw_curr();
        if !raw.is_ascii_alphabetic() {
            m.w_idx += 1;
            continue;
        }
        let curr = raw.to_ascii_uppercase();
        let prev = m.prev();
        if curr == prev && curr != b'C' {
            m.w_idx += 1;
            continue;
        }
        match curr {
            b'B' => {
                if prev != b'M' {
                    m.phonize(b'B');
                }
            }
            b'C' => {
                let next = m.next();
                if makesoft(next) {
                    if next == b'I' && m.after_next() == b'A' {
                        m.phonize(b'X');
                    } else if prev == b'S' {
                        // dropped
                    } else {
                        m.phonize(b'S');
                    }
                } else if next == b'H' {
                    m.phonize(b'X');
                    skip += 1;
                } else {
                    m.phonize(b'K');
                }
            }
            b'D' => {
                if m.next() == b'G' && makesoft(m.after_next()) {
                    m.phonize(b'J');
                    skip += 1;
                } else {
                    m.phonize(b'T');
                }
            }
            b'G' => {
                let next = m.next();
                if next == b'H' {
                    if !(noghtof(m.back(3)) || m.back(4) == b'H') {
                        m.phonize(b'F');
                        skip += 1;
                    }
                } else if next == b'N' {
                    let after = m.after_next();
                    if !(after == 0
                        || !after.is_ascii_alphabetic()
                        || (after == b'E' && m.ahead(3) == b'D'))
                    {
                        m.phonize(b'K');
                    }
                } else if makesoft(next) && prev != b'G' {
                    m.phonize(b'J');
                } else {
                    m.phonize(b'K');
                }
            }
            b'H' => {
                if isvowel(m.next()) && !affecth(prev) {
                    m.phonize(b'H');
                }
            }
            b'K' => {
                if prev != b'C' {
                    m.phonize(b'K');
                }
            }
            b'P' => {
                if m.next() == b'H' {
                    m.phonize(b'F');
                } else {
                    m.phonize(b'P');
                }
            }
            b'Q' => m.phonize(b'K'),
            b'S' => {
                let next = m.next();
                if next == b'I' && matches!(m.after_next(), b'O' | b'A') {
                    m.phonize(b'X');
                } else if next == b'H' {
                    m.phonize(b'X');
                    skip += 1;
                } else {
                    m.phonize(b'S');
                }
            }
            b'T' => {
                let next = m.next();
                if next == b'I' && matches!(m.after_next(), b'O' | b'A') {
                    m.phonize(b'X');
                } else if next == b'H' {
                    m.phonize(b'0');
                    skip += 1;
                } else if !(next == b'C' && m.after_next() == b'H') {
                    m.phonize(b'T');
                }
            }
            b'V' => m.phonize(b'F'),
            b'W' => {
                if isvowel(m.next()) {
                    m.phonize(b'W');
                }
            }
            b'X' => {
                m.phonize(b'K');
                m.phonize(b'S');
            }
            b'Y' => {
                if isvowel(m.next()) {
                    m.phonize(b'Y');
                }
            }
            b'Z' => m.phonize(b'S'),
            c @ (b'F' | b'J' | b'L' | b'M' | b'N' | b'R') => m.phonize(c),
            _ => {}
        }
        m.w_idx += skip + 1;
    }
    m.out
}

fn metaphone(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(vm, args, 0);
    let max = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if max < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    zs(metaphone_of(&st, max))
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("standard", soundex(php_param!(string: string)) -> string),
    php_function!("standard", metaphone(
        php_param!(string: string), php_param!(max_phonemes: int = php_default!(0))
    ) -> string),
];
