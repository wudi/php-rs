//! zlib-historic's own deflate core: a port of zlib's deflate.c and trees.c with
//! the release-class differences as switches.
//!
//! Ported from upstream zlib 1.3.1 deflate.c / trees.c (Copyright (C)
//! 1995-2024 Jean-loup Gailly and Mark Adler) for the Stock class (1.2.13–1.4)
//! and from zlib 1.0.9 deflate.c / trees.c (Copyright (C) 1995-1998 Jean-loup
//! Gailly) for the 1.0.6–1.0.9 class. zlib licence; altered: translated to Rust,
//! output to an unbounded buffer (the session model of the crate), framing and
//! checksums left to [`crate::Encoder`].
//!
//! Classes implemented so far (each one is enabled in [`supports`] only once the
//! oracle gate passes it). The other classes from 1.1.1 on are covered for the
//! common one-shot shape only, where their deflate data is Stock's:
//!
//! - `E1_2_13` (Stock): `insert`, `high_water`, `sym_buf`, the rewritten
//!   `deflate_stored`, `deflate_rle`/`deflate_huff`, `Z_BLOCK`, `Z_FIXED`,
//!   `deflateParams()` through `Z_BLOCK` with the level-0 hash rule;
//! - `E1_0_6` (Legacy1_0): `_tr_tally` with the `TRUNCATE_BLOCK` early cut
//!   (every 4,096th symbol at level > 2), the 1.0.x `deflate_stored`, stale
//!   `hash_head`, Huffman-only inside `deflate_fast`/`deflate_slow`, an end
//!   block on every flush, `_tr_align`'s `last_eob_len` rule, `d_buf`/`l_buf`
//!   overlaid on `pending_buf`, and the 1.0.x `deflateSetDictionary()`.

mod trees;

use super::{EngineConfig, ParamsFlush, RawDeflate};
use crate::error::Error;
use crate::params::{ContainerKind, Flush, Level, Strategy};
use crate::profile::Era;
use alloc::vec;
use alloc::vec::Vec;
use trees::{BlockInput, Pend, SymLayout, Trees};

const MIN_MATCH: u32 = 3;
const MAX_MATCH: u32 = 258;
const MIN_LOOKAHEAD: u32 = MAX_MATCH + MIN_MATCH + 1;
const TOO_FAR: u32 = 4096;
const WIN_INIT: u64 = MAX_MATCH as u64;
const MAX_STORED: u32 = 65535;

/// What this core reproduces (gated by `gate/tests/oracle.rs`): every session
/// of the two ported classes, and the common one-shot shape of every class
/// from 1.1.1 on.
pub(crate) fn supports(cfg: &EngineConfig) -> bool {
    matches!(cfg.era, Era::E1_2_13 | Era::E1_0_6) || common_one_shot(cfg)
}

/// One `deflate(Z_FINISH)` at levels 1–9 with windowBits 15, memLevel 8, the
/// default strategy and no dictionary. From 1.1.1 (when the early block cut
/// went away) every class writes the same deflate data as Stock for this
/// shape; the release differences left are in the framing, which
/// [`crate::Encoder`] supplies.
fn common_one_shot(cfg: &EngineConfig) -> bool {
    cfg.one_shot
        && !cfg.dictionary
        && cfg.era >= Era::E1_1_1
        && cfg.level != Level::L0
        && cfg.strategy == Strategy::Default
        && cfg.window_bits == 15
        && cfg.mem_level == 8
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Func {
    Stored,
    Fast,
    Slow,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BState {
    NeedMore,
    BlockDone,
    FinishStarted,
    FinishDone,
}

struct Cfg {
    good: u16,
    lazy: u16,
    nice: u16,
    chain: u16,
    func: Func,
}

const fn c(good: u16, lazy: u16, nice: u16, chain: u16, func: Func) -> Cfg {
    Cfg {
        good,
        lazy,
        nice,
        chain,
        func,
    }
}

/// `configuration_table` (the same in every release from 1.0.1 to 1.4).
const TABLE: [Cfg; 10] = [
    c(0, 0, 0, 0, Func::Stored),
    c(4, 4, 8, 4, Func::Fast),
    c(4, 5, 16, 8, Func::Fast),
    c(4, 6, 32, 32, Func::Fast),
    c(4, 4, 16, 16, Func::Slow),
    c(8, 16, 32, 32, Func::Slow),
    c(8, 16, 128, 128, Func::Slow),
    c(8, 32, 128, 256, Func::Slow),
    c(32, 128, 258, 1024, Func::Slow),
    c(32, 258, 258, 4096, Func::Slow),
];

/// The era switches in effect.
#[derive(Clone, Copy)]
struct Rules {
    /// zlib 1.0.x deflate.c / trees.c
    v10: bool,
}

/// The deflate state (`deflate_state` without the wrapper fields).
pub(crate) struct Core {
    r: Rules,
    raw: bool,
    level: u8,
    strategy: Strategy,
    finished: bool,
    output_size: fn(usize) -> usize,

    w_size: u32,
    w_mask: u32,
    window: Vec<u8>,
    window_size: u64,
    prev: Vec<u16>,
    head: Vec<u16>,
    ins_h: u32,
    hash_mask: u32,
    hash_shift: u32,

    block_start: i64,
    match_length: u32,
    prev_match: u32,
    match_available: bool,
    strstart: u32,
    match_start: u32,
    lookahead: u32,
    prev_length: u32,
    max_chain_length: u32,
    max_lazy_match: u32,
    good_match: u32,
    nice_match: u32,
    insert: u32,
    high_water: u64,
    /// `s->matches`: match count in 1.0.x `_tr_tally`; the stored-mode slide
    /// state in 1.2.9+
    matches: u32,

    lit_bufsize: u32,
    /// symbols in the current block (`last_lit`, or `sym_next / 3`)
    syms: usize,
    sym_end: usize,
    layout: SymLayout,
    pending_buf_size: u64,
    p: Pend,
    t: Trees,

    // the current deflate() call
    input: Vec<u8>,
    in_pos: usize,
    out: Vec<u8>,
}

impl Core {
    pub(crate) fn new(cfg: &EngineConfig, output_size: fn(usize) -> usize) -> Self {
        let r = Rules {
            v10: cfg.era <= Era::E1_0_6,
        };
        let w_bits = cfg.window_bits as u32;
        let w_size = 1u32 << w_bits;
        let hash_bits = cfg.mem_level as u32 + 7;
        let hash_size = 1u32 << hash_bits;
        let lit_bufsize = 1u32 << (cfg.mem_level as u32 + 6);
        let pending_buf_size = lit_bufsize as u64 * 4;
        let layout = if r.v10 {
            // overlay = pending_buf as ush[]; d_buf = overlay + lit_bufsize/2;
            // l_buf = pending_buf + 3 * lit_bufsize
            SymLayout::DL {
                d_at: lit_bufsize as usize,
                l_at: 3 * lit_bufsize as usize,
            }
        } else {
            SymLayout::Sym {
                at: lit_bufsize as usize,
            }
        };
        let mut s = Core {
            r,
            raw: cfg.container == ContainerKind::Raw,
            level: cfg.level.get(),
            strategy: cfg.strategy,
            finished: false,
            output_size,
            w_size,
            w_mask: w_size - 1,
            window: vec![0; 2 * w_size as usize],
            window_size: 2 * w_size as u64,
            prev: vec![0; w_size as usize],
            head: vec![0; hash_size as usize],
            ins_h: 0,
            hash_mask: hash_size - 1,
            hash_shift: hash_bits.div_ceil(MIN_MATCH),
            block_start: 0,
            match_length: MIN_MATCH - 1,
            prev_match: 0,
            match_available: false,
            strstart: 0,
            match_start: 0,
            lookahead: 0,
            prev_length: MIN_MATCH - 1,
            max_chain_length: 0,
            max_lazy_match: 0,
            good_match: 0,
            nice_match: 0,
            insert: 0,
            high_water: 0,
            matches: 0,
            lit_bufsize,
            syms: 0,
            sym_end: lit_bufsize as usize - 1,
            layout,
            pending_buf_size,
            p: Pend {
                buf: vec![0; pending_buf_size as usize],
                pending: 0,
                bi_buf: 0,
                bi_valid: 0,
            },
            t: Trees::new(),
            input: Vec::new(),
            in_pos: 0,
            out: Vec::new(),
        };
        s.lm_init();
        s
    }

    #[inline]
    fn max_dist(&self) -> u32 {
        self.w_size - MIN_LOOKAHEAD
    }

    #[inline]
    fn avail_in(&self) -> usize {
        self.input.len() - self.in_pos
    }

    fn set_config(&mut self, level: u8) {
        let t = &TABLE[level as usize];
        self.max_lazy_match = t.lazy as u32;
        self.good_match = t.good as u32;
        self.nice_match = t.nice as u32;
        self.max_chain_length = t.chain as u32;
    }

    fn clear_hash(&mut self) {
        for h in self.head.iter_mut() {
            *h = 0;
        }
    }

    fn lm_init(&mut self) {
        self.window_size = 2 * self.w_size as u64;
        self.clear_hash();
        self.set_config(self.level);
        self.strstart = 0;
        self.block_start = 0;
        self.lookahead = 0;
        self.insert = 0;
        self.match_length = MIN_MATCH - 1;
        self.prev_length = MIN_MATCH - 1;
        self.match_available = false;
        self.ins_h = 0;
    }

    #[inline]
    fn update_hash(&mut self, c: u8) {
        self.ins_h = ((self.ins_h << self.hash_shift) ^ c as u32) & self.hash_mask;
    }

    /// `INSERT_STRING`: returns the previous head of the hash chain.
    #[inline]
    fn insert_string(&mut self, str: u32) -> u32 {
        let c = self.window[(str + MIN_MATCH - 1) as usize];
        self.update_hash(c);
        let h = self.head[self.ins_h as usize];
        self.prev[(str & self.w_mask) as usize] = h;
        self.head[self.ins_h as usize] = str as u16;
        h as u32
    }

    fn slide_hash(&mut self) {
        let wsize = self.w_size;
        for p in self.head.iter_mut() {
            let m = *p as u32;
            *p = if m >= wsize { (m - wsize) as u16 } else { 0 };
        }
        for p in self.prev.iter_mut() {
            let m = *p as u32;
            *p = if m >= wsize { (m - wsize) as u16 } else { 0 };
        }
    }

    /// `read_buf()` into the window at `at`.
    fn read_buf_window(&mut self, at: usize, size: usize) -> usize {
        let len = self.avail_in().min(size);
        if len == 0 {
            return 0;
        }
        self.window[at..at + len].copy_from_slice(&self.input[self.in_pos..self.in_pos + len]);
        self.in_pos += len;
        len
    }

    fn fill_window(&mut self) {
        let wsize = self.w_size;
        loop {
            let mut more = (self.window_size - self.lookahead as u64 - self.strstart as u64) as u32;
            if self.strstart >= wsize + self.max_dist() {
                let n = if self.r.v10 { wsize } else { wsize - more };
                let (lo, hi) = self.window.split_at_mut(wsize as usize);
                lo[..n as usize].copy_from_slice(&hi[..n as usize]);
                self.match_start = self.match_start.wrapping_sub(wsize);
                self.strstart -= wsize;
                self.block_start -= wsize as i64;
                if !self.r.v10 && self.insert > self.strstart {
                    self.insert = self.strstart;
                }
                self.slide_hash();
                more += wsize;
            }
            if self.avail_in() == 0 {
                break;
            }
            let at = (self.strstart + self.lookahead) as usize;
            let n = self.read_buf_window(at, more as usize);
            self.lookahead += n as u32;
            if self.r.v10 {
                if self.lookahead >= MIN_MATCH {
                    self.ins_h = self.window[self.strstart as usize] as u32;
                    let c = self.window[self.strstart as usize + 1];
                    self.update_hash(c);
                }
            } else if self.lookahead + self.insert >= MIN_MATCH {
                let mut str = self.strstart - self.insert;
                self.ins_h = self.window[str as usize] as u32;
                let c = self.window[str as usize + 1];
                self.update_hash(c);
                while self.insert != 0 {
                    let c = self.window[(str + MIN_MATCH - 1) as usize];
                    self.update_hash(c);
                    self.prev[(str & self.w_mask) as usize] = self.head[self.ins_h as usize];
                    self.head[self.ins_h as usize] = str as u16;
                    str += 1;
                    self.insert -= 1;
                    if self.lookahead + self.insert < MIN_MATCH {
                        break;
                    }
                }
            }
            if !(self.lookahead < MIN_LOOKAHEAD && self.avail_in() != 0) {
                break;
            }
        }
        if !self.r.v10 && self.high_water < self.window_size {
            let curr = self.strstart as u64 + self.lookahead as u64;
            if self.high_water < curr {
                let init = (self.window_size - curr).min(WIN_INIT);
                for b in &mut self.window[curr as usize..(curr + init) as usize] {
                    *b = 0;
                }
                self.high_water = curr + init;
            } else if self.high_water < curr + WIN_INIT {
                let init =
                    (curr + WIN_INIT - self.high_water).min(self.window_size - self.high_water);
                let hw = self.high_water as usize;
                for b in &mut self.window[hw..hw + init as usize] {
                    *b = 0;
                }
                self.high_water += init;
            }
        }
    }

    fn longest_match(&mut self, mut cur_match: u32) -> u32 {
        let mut chain_length = self.max_chain_length;
        let w = &self.window;
        let scan = self.strstart as usize;
        let mut best_len = self.prev_length as i32;
        let mut nice_match = self.nice_match as i32;
        let limit = if self.strstart > self.max_dist() {
            self.strstart - self.max_dist()
        } else {
            0
        };
        let mut scan_end1 = w[scan + best_len as usize - 1];
        let mut scan_end = w[scan + best_len as usize];
        if self.prev_length >= self.good_match {
            chain_length >>= 2;
        }
        if nice_match as u32 > self.lookahead {
            nice_match = self.lookahead as i32;
        }
        let scan01 = [w[scan], w[scan + 1]];
        loop {
            let m = cur_match as usize;
            let bl = best_len as usize;
            if w[m + bl - 1..m + bl + 1] == [scan_end1, scan_end] && w[m..m + 2] == scan01 {
                // scan[2] and match[2] are not compared (equal by the hash).
                // zlib's unrolled `do { } while (*++scan == *++match ...)` loop
                // stops at the first difference from offset 3 on, or at
                // MAX_MATCH; the common prefix of the two tails is that length.
                let a = &w[scan + 3..scan + MAX_MATCH as usize];
                let b = &w[m + 3..m + MAX_MATCH as usize];
                let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                let len = 3 + same as i32;
                if len > best_len {
                    self.match_start = cur_match;
                    best_len = len;
                    if len >= nice_match {
                        break;
                    }
                    scan_end1 = w[scan + best_len as usize - 1];
                    scan_end = w[scan + best_len as usize];
                }
            }
            cur_match = self.prev[(cur_match & self.w_mask) as usize] as u32;
            if cur_match <= limit {
                break;
            }
            chain_length = chain_length.wrapping_sub(1);
            if chain_length == 0 {
                break;
            }
        }
        if best_len as u32 <= self.lookahead {
            best_len as u32
        } else {
            self.lookahead
        }
    }

    // ------------------------------------------------------------ trees glue

    /// `_tr_tally()`: record a literal (`dist == 0`) or a match; true when the
    /// block must be flushed.
    #[inline]
    fn tally(&mut self, dist: u32, lc: u32) -> bool {
        self.layout
            .write(&mut self.p.buf, self.syms, dist as u16, lc as u8);
        self.syms += 1;
        if dist == 0 {
            self.t.tally_lit(lc as usize);
        } else {
            if self.r.v10 {
                self.matches += 1;
            }
            self.t.tally_dist(dist as usize, lc as usize);
        }
        if self.r.v10 {
            // TRUNCATE_BLOCK
            let last_lit = self.syms;
            if self.level > 2 && last_lit & 0xfff == 0 {
                let out_length = self.t.truncate_estimate(last_lit);
                let in_length = (self.strstart as i64 - self.block_start) as u64;
                if (self.matches as usize) < last_lit / 2 && out_length < in_length / 2 {
                    return true;
                }
            }
            return last_lit == self.lit_bufsize as usize - 1;
        }
        self.syms == self.sym_end
    }

    fn flush_pending(&mut self) {
        if !self.r.v10 {
            self.p.bi_flush();
        }
        let n = self.p.pending;
        if n == 0 {
            return;
        }
        self.out.extend_from_slice(&self.p.buf[..n]);
        self.p.pending = 0;
    }

    fn tr_flush_block(&mut self, buf: Option<(usize, usize)>, stored_len: u64, last: bool) {
        let b = BlockInput {
            buf: buf.map(|(a, n)| &self.window[a..a + n]),
            stored_len,
            last,
            level: self.level,
            fixed: !self.r.v10 && self.strategy == Strategy::Fixed,
            syms: self.syms,
            layout: self.layout,
        };
        self.t.flush_block(&mut self.p, b);
        self.syms = 0;
        self.matches = 0;
    }

    /// `FLUSH_BLOCK_ONLY`.
    fn flush_block_only(&mut self, last: bool) {
        let len = (self.strstart as i64 - self.block_start) as u64;
        let buf = if self.block_start >= 0 {
            Some((self.block_start as usize, len as usize))
        } else {
            None
        };
        self.tr_flush_block(buf, len, last);
        self.block_start = self.strstart as i64;
        self.flush_pending();
    }

    // ------------------------------------------------------- compress funcs

    fn deflate_stored_v10(&mut self, flush: Flush) -> BState {
        let mut max_block_size: u64 = 0xffff;
        if max_block_size > self.pending_buf_size - 5 {
            max_block_size = self.pending_buf_size - 5;
        }
        loop {
            if self.lookahead <= 1 {
                self.fill_window();
                if self.lookahead == 0 && flush == Flush::None {
                    return BState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }
            self.strstart += self.lookahead;
            self.lookahead = 0;
            let max_start = (self.block_start as u64).wrapping_add(max_block_size);
            if self.strstart == 0 || self.strstart as u64 >= max_start {
                self.lookahead = (self.strstart as u64).wrapping_sub(max_start) as u32;
                self.strstart = max_start as u32;
                self.flush_block_only(false);
            }
            if self.strstart.wrapping_sub(self.block_start as u32) >= self.max_dist() {
                self.flush_block_only(false);
            }
        }
        self.flush_block_only(flush == Flush::Finish);
        if flush == Flush::Finish {
            BState::FinishDone
        } else {
            BState::BlockDone
        }
    }

    /// 1.2.9+ `deflate_stored()` (as in 1.3.1).
    fn deflate_stored(&mut self, flush: Flush) -> BState {
        let mut min_block = (self.pending_buf_size - 5).min(self.w_size as u64) as u32;
        let mut last = false;
        let used0 = self.avail_in();
        let limit = (self.output_size)(self.input.len()) as u64;
        let mut avail_out = limit.saturating_sub(self.out.len() as u64);
        loop {
            let mut len = MAX_STORED;
            let mut have = ((self.p.bi_valid + 42) >> 3) as u64;
            if avail_out < have {
                break;
            }
            have = avail_out - have;
            let mut left = (self.strstart as i64 - self.block_start) as u32;
            let ai = self.avail_in() as u64;
            if len as u64 > left as u64 + ai {
                len = (left as u64 + ai) as u32;
            }
            if len as u64 > have {
                len = have as u32;
            }
            if len < min_block
                && ((len == 0 && flush != Flush::Finish)
                    || flush == Flush::None
                    || len as u64 != left as u64 + ai)
            {
                break;
            }
            last = flush == Flush::Finish && len as u64 == left as u64 + ai;
            self.t.stored_block(&mut self.p, None, 0, last);
            let pn = self.p.pending;
            self.p.buf[pn - 4] = len as u8;
            self.p.buf[pn - 3] = (len >> 8) as u8;
            self.p.buf[pn - 2] = !len as u8;
            self.p.buf[pn - 1] = (!len >> 8) as u8;
            self.flush_pending();
            if left != 0 {
                if left > len {
                    left = len;
                }
                let bs = self.block_start as usize;
                self.out
                    .extend_from_slice(&self.window[bs..bs + left as usize]);
                self.block_start += left as i64;
                len -= left;
            }
            if len != 0 {
                let a = self.in_pos;
                self.out.extend_from_slice(&self.input[a..a + len as usize]);
                self.in_pos += len as usize;
            }
            avail_out = limit.saturating_sub(self.out.len() as u64);
            if last {
                break;
            }
        }
        let used = (used0 - self.avail_in()) as u32;
        if used != 0 {
            let next_in = self.in_pos;
            if used >= self.w_size {
                self.matches = 2;
                let w = self.w_size as usize;
                self.window[..w].copy_from_slice(&self.input[next_in - w..next_in]);
                self.strstart = self.w_size;
                self.insert = self.strstart;
            } else {
                if self.window_size - self.strstart as u64 <= used as u64 {
                    self.strstart -= self.w_size;
                    let (lo, hi) = self.window.split_at_mut(self.w_size as usize);
                    lo[..self.strstart as usize].copy_from_slice(&hi[..self.strstart as usize]);
                    if self.matches < 2 {
                        self.matches += 1;
                    }
                    if self.insert > self.strstart {
                        self.insert = self.strstart;
                    }
                }
                let ss = self.strstart as usize;
                self.window[ss..ss + used as usize]
                    .copy_from_slice(&self.input[next_in - used as usize..next_in]);
                self.strstart += used;
                self.insert += used.min(self.w_size - self.insert);
            }
            self.block_start = self.strstart as i64;
        }
        if self.high_water < self.strstart as u64 {
            self.high_water = self.strstart as u64;
        }
        if last {
            return BState::FinishDone;
        }
        if flush != Flush::None
            && flush != Flush::Finish
            && self.avail_in() == 0
            && self.strstart as i64 == self.block_start
        {
            return BState::BlockDone;
        }
        let mut have = (self.window_size - self.strstart as u64) as u32;
        if self.avail_in() as u64 > have as u64 && self.block_start >= self.w_size as i64 {
            self.block_start -= self.w_size as i64;
            self.strstart -= self.w_size;
            let (lo, hi) = self.window.split_at_mut(self.w_size as usize);
            lo[..self.strstart as usize].copy_from_slice(&hi[..self.strstart as usize]);
            if self.matches < 2 {
                self.matches += 1;
            }
            have += self.w_size;
            if self.insert > self.strstart {
                self.insert = self.strstart;
            }
        }
        if have as usize > self.avail_in() {
            have = self.avail_in() as u32;
        }
        if have != 0 {
            let ss = self.strstart as usize;
            self.read_buf_window(ss, have as usize);
            self.strstart += have;
            self.insert += have.min(self.w_size - self.insert);
        }
        if self.high_water < self.strstart as u64 {
            self.high_water = self.strstart as u64;
        }
        let have = ((self.p.bi_valid + 42) >> 3) as u64;
        let have = (self.pending_buf_size - have).min(MAX_STORED as u64) as u32;
        min_block = have.min(self.w_size);
        let left = (self.strstart as i64 - self.block_start) as u32;
        if left >= min_block
            || ((left != 0 || flush == Flush::Finish)
                && flush != Flush::None
                && self.avail_in() == 0
                && left <= have)
        {
            let len = left.min(have);
            last = flush == Flush::Finish && self.avail_in() == 0 && len == left;
            let bs = self.block_start as usize;
            let (t, p, w) = (&mut self.t, &mut self.p, &self.window);
            t.stored_block(p, Some(&w[bs..bs + len as usize]), len as usize, last);
            self.block_start += len as i64;
            self.flush_pending();
        }
        if last {
            BState::FinishStarted
        } else {
            BState::NeedMore
        }
    }

    /// The end of `deflate_fast`/`deflate_slow`/`deflate_rle`/`deflate_huff`.
    fn finish_block(&mut self, flush: Flush) -> BState {
        if self.r.v10 {
            self.flush_block_only(flush == Flush::Finish);
            return if flush == Flush::Finish {
                BState::FinishDone
            } else {
                BState::BlockDone
            };
        }
        if flush == Flush::Finish {
            self.flush_block_only(true);
            return BState::FinishDone;
        }
        if self.syms != 0 {
            self.flush_block_only(false);
        }
        BState::BlockDone
    }

    fn deflate_fast(&mut self, flush: Flush) -> BState {
        let mut hash_head: u32 = 0;
        loop {
            if self.lookahead < MIN_LOOKAHEAD {
                self.fill_window();
                if self.lookahead < MIN_LOOKAHEAD && flush == Flush::None {
                    return BState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }
            if !self.r.v10 {
                hash_head = 0;
            }
            if self.lookahead >= MIN_MATCH {
                hash_head = self.insert_string(self.strstart);
            }
            if hash_head != 0
                && self.strstart.wrapping_sub(hash_head) <= self.max_dist()
                && !(self.r.v10 && self.strategy == Strategy::HuffmanOnly)
            {
                self.match_length = self.longest_match(hash_head);
            }
            let bflush;
            if self.match_length >= MIN_MATCH {
                bflush = self.tally(
                    self.strstart - self.match_start,
                    self.match_length - MIN_MATCH,
                );
                self.lookahead -= self.match_length;
                if self.match_length <= self.max_lazy_match && self.lookahead >= MIN_MATCH {
                    self.match_length -= 1;
                    loop {
                        self.strstart += 1;
                        hash_head = self.insert_string(self.strstart);
                        self.match_length -= 1;
                        if self.match_length == 0 {
                            break;
                        }
                    }
                    self.strstart += 1;
                } else {
                    self.strstart += self.match_length;
                    self.match_length = 0;
                    self.ins_h = self.window[self.strstart as usize] as u32;
                    let c = self.window[self.strstart as usize + 1];
                    self.update_hash(c);
                }
            } else {
                bflush = self.tally(0, self.window[self.strstart as usize] as u32);
                self.lookahead -= 1;
                self.strstart += 1;
            }
            if bflush {
                self.flush_block_only(false);
            }
        }
        if !self.r.v10 {
            self.insert = self.strstart.min(MIN_MATCH - 1);
        }
        self.finish_block(flush)
    }

    fn deflate_slow(&mut self, flush: Flush) -> BState {
        let mut hash_head: u32 = 0;
        loop {
            if self.lookahead < MIN_LOOKAHEAD {
                self.fill_window();
                if self.lookahead < MIN_LOOKAHEAD && flush == Flush::None {
                    return BState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }
            if !self.r.v10 {
                hash_head = 0;
            }
            if self.lookahead >= MIN_MATCH {
                hash_head = self.insert_string(self.strstart);
            }
            self.prev_length = self.match_length;
            self.prev_match = self.match_start;
            self.match_length = MIN_MATCH - 1;
            if hash_head != 0
                && self.prev_length < self.max_lazy_match
                && self.strstart.wrapping_sub(hash_head) <= self.max_dist()
            {
                if !(self.r.v10 && self.strategy == Strategy::HuffmanOnly) {
                    self.match_length = self.longest_match(hash_head);
                }
                if self.match_length <= 5
                    && (self.strategy == Strategy::Filtered
                        || (self.match_length == MIN_MATCH
                            && self.strstart.wrapping_sub(self.match_start) > TOO_FAR))
                {
                    self.match_length = MIN_MATCH - 1;
                }
            }
            if self.prev_length >= MIN_MATCH && self.match_length <= self.prev_length {
                let max_insert = self.strstart + self.lookahead - MIN_MATCH;
                let bflush = self.tally(
                    self.strstart - 1 - self.prev_match,
                    self.prev_length - MIN_MATCH,
                );
                self.lookahead -= self.prev_length - 1;
                self.prev_length -= 2;
                loop {
                    self.strstart += 1;
                    if self.strstart <= max_insert {
                        hash_head = self.insert_string(self.strstart);
                    }
                    self.prev_length -= 1;
                    if self.prev_length == 0 {
                        break;
                    }
                }
                self.match_available = false;
                self.match_length = MIN_MATCH - 1;
                self.strstart += 1;
                if bflush {
                    self.flush_block_only(false);
                }
            } else if self.match_available {
                let c = self.window[self.strstart as usize - 1] as u32;
                if self.tally(0, c) {
                    self.flush_block_only(false);
                }
                self.strstart += 1;
                self.lookahead -= 1;
            } else {
                self.match_available = true;
                self.strstart += 1;
                self.lookahead -= 1;
            }
        }
        if self.match_available {
            let c = self.window[self.strstart as usize - 1] as u32;
            self.tally(0, c);
            self.match_available = false;
        }
        if !self.r.v10 {
            self.insert = self.strstart.min(MIN_MATCH - 1);
        }
        self.finish_block(flush)
    }

    fn deflate_rle(&mut self, flush: Flush) -> BState {
        loop {
            if self.lookahead <= MAX_MATCH {
                self.fill_window();
                if self.lookahead <= MAX_MATCH && flush == Flush::None {
                    return BState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }
            self.match_length = 0;
            if self.lookahead >= MIN_MATCH && self.strstart > 0 {
                let w = &self.window;
                let mut scan = self.strstart as usize - 1;
                let prev = w[scan];
                if prev == w[scan + 1] && prev == w[scan + 2] && prev == w[scan + 3] {
                    scan += 3;
                    let strend = self.strstart as usize + MAX_MATCH as usize;
                    'r: loop {
                        for _ in 0..8 {
                            scan += 1;
                            if prev != w[scan] {
                                break 'r;
                            }
                        }
                        if scan >= strend {
                            break;
                        }
                    }
                    self.match_length = MAX_MATCH - (strend - scan) as u32;
                    if self.match_length > self.lookahead {
                        self.match_length = self.lookahead;
                    }
                }
            }
            let bflush;
            if self.match_length >= MIN_MATCH {
                bflush = self.tally(1, self.match_length - MIN_MATCH);
                self.lookahead -= self.match_length;
                self.strstart += self.match_length;
                self.match_length = 0;
            } else {
                bflush = self.tally(0, self.window[self.strstart as usize] as u32);
                self.lookahead -= 1;
                self.strstart += 1;
            }
            if bflush {
                self.flush_block_only(false);
            }
        }
        self.insert = 0;
        self.finish_block(flush)
    }

    fn deflate_huff(&mut self, flush: Flush) -> BState {
        loop {
            if self.lookahead == 0 {
                self.fill_window();
                if self.lookahead == 0 {
                    if flush == Flush::None {
                        return BState::NeedMore;
                    }
                    break;
                }
            }
            self.match_length = 0;
            let bflush = self.tally(0, self.window[self.strstart as usize] as u32);
            self.lookahead -= 1;
            self.strstart += 1;
            if bflush {
                self.flush_block_only(false);
            }
        }
        self.insert = 0;
        self.finish_block(flush)
    }

    /// The compression part of `deflate()` (after the header).
    fn run(&mut self, flush: Flush) -> Result<(), Error> {
        if self.finished && self.avail_in() != 0 {
            return Err(Error::Finished);
        }
        if !(self.avail_in() != 0
            || self.lookahead != 0
            || (flush != Flush::None && !self.finished))
        {
            return Ok(());
        }
        let func = TABLE[self.level as usize].func;
        let bstate = if self.r.v10 {
            match func {
                Func::Stored => self.deflate_stored_v10(flush),
                Func::Fast => self.deflate_fast(flush),
                Func::Slow => self.deflate_slow(flush),
            }
        } else if self.level == 0 {
            // A bounded output can force a window copy instead of a direct
            // block. Resume after draining pending output until the input
            // and any requested flush have both been consumed.
            let mut state = self.deflate_stored(flush);
            while state == BState::NeedMore && (self.avail_in() != 0 || flush != Flush::None) {
                state = self.deflate_stored(flush);
            }
            state
        } else if self.strategy == Strategy::HuffmanOnly {
            self.deflate_huff(flush)
        } else if self.strategy == Strategy::Rle {
            self.deflate_rle(flush)
        } else if func == Func::Fast {
            self.deflate_fast(flush)
        } else {
            self.deflate_slow(flush)
        };
        if matches!(bstate, BState::FinishStarted | BState::FinishDone) {
            self.finished = true;
        }
        if matches!(bstate, BState::NeedMore | BState::FinishStarted) {
            return Ok(());
        }
        if bstate == BState::BlockDone {
            if flush == Flush::Partial {
                self.t.align(&mut self.p, self.r.v10);
            } else if flush != Flush::Block {
                self.t.stored_block(&mut self.p, None, 0, false);
                if flush == Flush::Full {
                    self.clear_hash();
                    if !self.r.v10 && self.lookahead == 0 {
                        self.strstart = 0;
                        self.block_start = 0;
                        self.insert = 0;
                    }
                }
            }
            self.flush_pending();
        }
        Ok(())
    }

    fn call(&mut self, input: &[u8], flush: Flush, out: &mut Vec<u8>) -> Result<(), Error> {
        self.input.clear();
        self.input.extend_from_slice(input);
        self.in_pos = 0;
        self.out = core::mem::take(out);
        let r = self.run(flush);
        *out = core::mem::take(&mut self.out);
        r
    }

    fn set_dictionary_v10(&mut self, dictionary: &[u8]) {
        let mut length = dictionary.len() as u32;
        if length < MIN_MATCH {
            return;
        }
        let mut d = dictionary;
        if length > self.max_dist() {
            length = self.max_dist();
            d = &dictionary[dictionary.len() - length as usize..];
        }
        self.window[..length as usize].copy_from_slice(&d[..length as usize]);
        self.strstart = length;
        self.block_start = length as i64;
        self.ins_h = self.window[0] as u32;
        let c = self.window[1];
        self.update_hash(c);
        for n in 0..=(length - MIN_MATCH) {
            self.insert_string(n);
        }
    }

    fn set_dictionary_modern(&mut self, dictionary: &[u8]) {
        let mut d = dictionary;
        if d.len() as u64 >= self.w_size as u64 {
            if self.raw {
                self.clear_hash();
                self.strstart = 0;
                self.block_start = 0;
                self.insert = 0;
            }
            d = &d[d.len() - self.w_size as usize..];
        }
        self.input.clear();
        self.input.extend_from_slice(d);
        self.in_pos = 0;
        self.fill_window();
        while self.lookahead >= MIN_MATCH {
            let mut str = self.strstart;
            let mut n = self.lookahead - (MIN_MATCH - 1);
            loop {
                let c = self.window[(str + MIN_MATCH - 1) as usize];
                self.update_hash(c);
                self.prev[(str & self.w_mask) as usize] = self.head[self.ins_h as usize];
                self.head[self.ins_h as usize] = str as u16;
                str += 1;
                n -= 1;
                if n == 0 {
                    break;
                }
            }
            self.strstart = str;
            self.lookahead = MIN_MATCH - 1;
            self.fill_window();
        }
        self.strstart += self.lookahead;
        self.block_start = self.strstart as i64;
        self.insert = self.lookahead;
        self.lookahead = 0;
        self.match_length = MIN_MATCH - 1;
        self.prev_length = MIN_MATCH - 1;
        self.match_available = false;
        self.input.clear();
        self.in_pos = 0;
    }
}

impl RawDeflate for Core {
    fn set_dictionary(&mut self, dictionary: &[u8]) -> Result<(), Error> {
        if self.r.v10 {
            self.set_dictionary_v10(dictionary);
        } else {
            self.set_dictionary_modern(dictionary);
        }
        Ok(())
    }

    fn params(
        &mut self,
        level: Level,
        strategy: Strategy,
        flush: ParamsFlush,
        out: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        let level = level.get();
        match flush {
            ParamsFlush::None => {}
            ParamsFlush::Run(f) | ParamsFlush::Skipped(f) => {
                if let ParamsFlush::Run(_) = flush {
                    self.call(&[], f, out)?;
                }
                // 1.2.12+: refuse to change parameters while data is buffered
                if !self.r.v10
                    && (self.strstart as i64 - self.block_start) + self.lookahead as i64 != 0
                {
                    return Ok(false);
                }
            }
        }
        if self.level != level {
            if !self.r.v10 && self.level == 0 && self.matches != 0 {
                if self.matches == 1 {
                    self.slide_hash();
                } else {
                    self.clear_hash();
                }
                self.matches = 0;
            }
            self.level = level;
            self.set_config(level);
        }
        self.strategy = strategy;
        Ok(true)
    }

    fn deflate(&mut self, input: &[u8], flush: Flush, out: &mut Vec<u8>) -> Result<(), Error> {
        self.call(input, flush, out)
    }
}
