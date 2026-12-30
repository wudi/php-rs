//! Port of zlib's trees.c: Huffman tree construction, block emission and the
//! bit writer.
//!
//! Ported from upstream zlib 1.3.1 trees.c (Copyright (C) 1995-2024 Jean-loup
//! Gailly; zlib licence) and zlib 1.0.9 trees.c (Copyright (C) 1995-1998
//! Jean-loup Gailly). Altered: translated to Rust. The tree code is the same in
//! every release; the era switches are in block alignment (`_tr_align` with
//! `last_eob_len` in 1.0.x), `Z_FIXED` (1.2.3+) and the symbol buffer layout,
//! which lives in the deflate state (see `super`).
//!
//! `ct_data`'s unions are kept: `fc` is Freq/Code and `dl` is Dad/Len, because
//! zlib's tree build relies on writing one and reading the other.

// index loops are kept as in trees.c, for line-by-line review against it
#![allow(clippy::needless_range_loop)]

pub(super) const LENGTH_CODES: usize = 29;
pub(super) const LITERALS: usize = 256;
pub(super) const L_CODES: usize = LITERALS + 1 + LENGTH_CODES;
pub(super) const D_CODES: usize = 30;
pub(super) const BL_CODES: usize = 19;
pub(super) const HEAP_SIZE: usize = 2 * L_CODES + 1;
const MAX_BITS: usize = 15;
const MAX_BL_BITS: u32 = 7;
pub(super) const END_BLOCK: usize = 256;
const REP_3_6: usize = 16;
const REPZ_3_10: usize = 17;
const REPZ_11_138: usize = 18;
const STORED_BLOCK: u32 = 0;
const STATIC_TREES: u32 = 1;
const DYN_TREES: u32 = 2;
const BUF_SIZE: i32 = 16;

const EXTRA_LBITS: [u8; LENGTH_CODES] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const EXTRA_DBITS: [u8; D_CODES] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const EXTRA_BLBITS: [u8; BL_CODES] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
const BL_ORDER: [u8; BL_CODES] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// `ct_data`: `fc` = Freq | Code, `dl` = Dad | Len.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Ct {
    pub fc: u16,
    pub dl: u16,
}

pub(super) struct Tables {
    pub length_code: [u8; 256],
    pub dist_code: [u8; 512],
    base_length: [u16; LENGTH_CODES],
    base_dist: [u16; D_CODES],
    static_ltree: [Ct; L_CODES + 2],
    static_dtree: [Ct; D_CODES],
}

const fn bi_reverse(mut code: u32, mut len: u32) -> u32 {
    let mut res = 0;
    loop {
        res |= code & 1;
        code >>= 1;
        res <<= 1;
        len -= 1;
        if len == 0 {
            break;
        }
    }
    res >> 1
}

/// `tr_static_init()`.
const fn build_tables() -> Tables {
    let mut t = Tables {
        length_code: [0; 256],
        dist_code: [0; 512],
        base_length: [0; LENGTH_CODES],
        base_dist: [0; D_CODES],
        static_ltree: [Ct { fc: 0, dl: 0 }; L_CODES + 2],
        static_dtree: [Ct { fc: 0, dl: 0 }; D_CODES],
    };
    let mut length = 0usize;
    let mut code = 0usize;
    while code < LENGTH_CODES - 1 {
        t.base_length[code] = length as u16;
        let mut n = 0;
        while n < (1 << EXTRA_LBITS[code]) {
            t.length_code[length] = code as u8;
            length += 1;
            n += 1;
        }
        code += 1;
    }
    t.length_code[length - 1] = code as u8;
    let mut dist = 0usize;
    code = 0;
    while code < 16 {
        t.base_dist[code] = dist as u16;
        let mut n = 0;
        while n < (1 << EXTRA_DBITS[code]) {
            t.dist_code[dist] = code as u8;
            dist += 1;
            n += 1;
        }
        code += 1;
    }
    dist >>= 7;
    while code < D_CODES {
        t.base_dist[code] = (dist << 7) as u16;
        let mut n = 0;
        while n < (1 << (EXTRA_DBITS[code] - 7)) {
            t.dist_code[256 + dist] = code as u8;
            dist += 1;
            n += 1;
        }
        code += 1;
    }
    let mut bl_count = [0u16; MAX_BITS + 1];
    let mut n = 0;
    while n <= 143 {
        t.static_ltree[n].dl = 8;
        bl_count[8] += 1;
        n += 1;
    }
    while n <= 255 {
        t.static_ltree[n].dl = 9;
        bl_count[9] += 1;
        n += 1;
    }
    while n <= 279 {
        t.static_ltree[n].dl = 7;
        bl_count[7] += 1;
        n += 1;
    }
    while n <= 287 {
        t.static_ltree[n].dl = 8;
        bl_count[8] += 1;
        n += 1;
    }
    // gen_codes(static_ltree, L_CODES + 1, bl_count)
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut c = 0u32;
    let mut bits = 1;
    while bits <= MAX_BITS {
        c = (c + bl_count[bits - 1] as u32) << 1;
        next_code[bits] = c as u16;
        bits += 1;
    }
    n = 0;
    while n <= L_CODES + 1 {
        let len = t.static_ltree[n].dl as usize;
        if len != 0 {
            t.static_ltree[n].fc = bi_reverse(next_code[len] as u32, len as u32) as u16;
            next_code[len] += 1;
        }
        n += 1;
    }
    n = 0;
    while n < D_CODES {
        t.static_dtree[n].dl = 5;
        t.static_dtree[n].fc = bi_reverse(n as u32, 5) as u16;
        n += 1;
    }
    t
}

pub(super) static T: Tables = build_tables();

#[inline]
pub(super) fn d_code(dist: usize) -> usize {
    if dist < 256 {
        T.dist_code[dist] as usize
    } else {
        T.dist_code[256 + (dist >> 7)] as usize
    }
}

/// `static_tree_desc`.
struct StaticDesc {
    stree: Option<&'static [Ct]>,
    extra: &'static [u8],
    extra_base: usize,
    elems: usize,
    max_length: u32,
}

static L_DESC: StaticDesc = StaticDesc {
    stree: Some(&T.static_ltree),
    extra: &EXTRA_LBITS,
    extra_base: LITERALS + 1,
    elems: L_CODES,
    max_length: MAX_BITS as u32,
};
static D_DESC: StaticDesc = StaticDesc {
    stree: Some(&T.static_dtree),
    extra: &EXTRA_DBITS,
    extra_base: 0,
    elems: D_CODES,
    max_length: MAX_BITS as u32,
};
static BL_DESC: StaticDesc = StaticDesc {
    stree: None,
    extra: &EXTRA_BLBITS,
    extra_base: 0,
    elems: BL_CODES,
    max_length: MAX_BL_BITS,
};

/// The heap and counters `build_tree()` works with.
struct Heap {
    heap: [i32; HEAP_SIZE],
    heap_len: usize,
    heap_max: usize,
    depth: [u8; HEAP_SIZE],
    bl_count: [u16; MAX_BITS + 1],
    opt_len: u64,
    static_len: u64,
}

/// The pending buffer and the bit writer (`pending_buf`, `pending`,
/// `bi_buf`, `bi_valid`).
pub(super) struct Pend {
    pub buf: alloc::vec::Vec<u8>,
    pub pending: usize,
    pub bi_buf: u16,
    pub bi_valid: i32,
}

impl Pend {
    #[inline]
    pub fn put_byte(&mut self, c: u8) {
        if self.pending >= self.buf.len() {
            // zlib would write past pending_buf here (undefined behaviour in the
            // release); grow instead of panicking
            self.buf.resize(self.pending + 1, 0);
        }
        self.buf[self.pending] = c;
        self.pending += 1;
    }
    #[inline]
    pub fn put_short(&mut self, w: u16) {
        self.put_byte(w as u8);
        self.put_byte((w >> 8) as u8);
    }
    #[inline]
    pub fn send_bits(&mut self, value: u32, length: i32) {
        if self.bi_valid > BUF_SIZE - length {
            self.bi_buf |= ((value as u16 as u32) << self.bi_valid) as u16;
            let b = self.bi_buf;
            self.put_short(b);
            self.bi_buf = ((value as u16 as u32) >> (BUF_SIZE - self.bi_valid)) as u16;
            self.bi_valid += length - BUF_SIZE;
        } else {
            self.bi_buf |= ((value as u16 as u32) << self.bi_valid) as u16;
            self.bi_valid += length;
        }
    }
    #[inline]
    fn send_code(&mut self, c: usize, tree: &[Ct]) {
        self.send_bits(tree[c].fc as u32, tree[c].dl as i32);
    }
    pub fn bi_flush(&mut self) {
        if self.bi_valid == 16 {
            let b = self.bi_buf;
            self.put_short(b);
            self.bi_buf = 0;
            self.bi_valid = 0;
        } else if self.bi_valid >= 8 {
            self.put_byte(self.bi_buf as u8);
            self.bi_buf >>= 8;
            self.bi_valid -= 8;
        }
    }
    pub fn bi_windup(&mut self) {
        if self.bi_valid > 8 {
            let b = self.bi_buf;
            self.put_short(b);
        } else if self.bi_valid > 0 {
            self.put_byte(self.bi_buf as u8);
        }
        self.bi_buf = 0;
        self.bi_valid = 0;
    }
}

/// Where a block's symbols are kept in `pending_buf`.
#[derive(Clone, Copy, Debug)]
pub(super) enum SymLayout {
    /// zlib 1.2.12+: `sym_buf` at `lit_bufsize`, 3 bytes per symbol
    /// (distance low, distance high, length/literal).
    Sym { at: usize },
    /// zlib up to 1.2.11: `d_buf` (u16, little endian as on the oracle host) at
    /// `d_at` and `l_buf` at `l_at`, overlaid on `pending_buf`.
    DL { d_at: usize, l_at: usize },
}

impl SymLayout {
    #[inline]
    pub fn read(self, buf: &[u8], i: usize) -> (usize, usize) {
        match self {
            SymLayout::Sym { at } => {
                let p = at + 3 * i;
                (
                    buf[p] as usize | (buf[p + 1] as usize) << 8,
                    buf[p + 2] as usize,
                )
            }
            SymLayout::DL { d_at, l_at } => {
                let p = d_at + 2 * i;
                (
                    buf[p] as usize | (buf[p + 1] as usize) << 8,
                    buf[l_at + i] as usize,
                )
            }
        }
    }
    #[inline]
    pub fn write(self, buf: &mut [u8], i: usize, dist: u16, lc: u8) {
        match self {
            SymLayout::Sym { at } => {
                let p = at + 3 * i;
                buf[p] = dist as u8;
                buf[p + 1] = (dist >> 8) as u8;
                buf[p + 2] = lc;
            }
            SymLayout::DL { d_at, l_at } => {
                let p = d_at + 2 * i;
                buf[p] = dist as u8;
                buf[p + 1] = (dist >> 8) as u8;
                buf[l_at + i] = lc;
            }
        }
    }
}

/// The trees.c part of `deflate_state`.
pub(super) struct Trees {
    pub dyn_ltree: [Ct; HEAP_SIZE],
    pub dyn_dtree: [Ct; 2 * D_CODES + 1],
    bl_tree: [Ct; 2 * BL_CODES + 1],
    l_max: i32,
    d_max: i32,
    h: Heap,
    /// 1.0.x: length of the last end-of-block code (for `_tr_align`)
    last_eob_len: i32,
}

impl Trees {
    pub fn new() -> Self {
        let mut t = Trees {
            dyn_ltree: [Ct::default(); HEAP_SIZE],
            dyn_dtree: [Ct::default(); 2 * D_CODES + 1],
            bl_tree: [Ct::default(); 2 * BL_CODES + 1],
            l_max: 0,
            d_max: 0,
            h: Heap {
                heap: [0; HEAP_SIZE],
                heap_len: 0,
                heap_max: 0,
                depth: [0; HEAP_SIZE],
                bl_count: [0; MAX_BITS + 1],
                opt_len: 0,
                static_len: 0,
            },
            last_eob_len: 8,
        };
        t.init_block();
        t
    }

    /// `init_block()`, without the `last_lit`/`sym_next`/`matches` reset, which
    /// the caller does.
    pub fn init_block(&mut self) {
        for n in 0..L_CODES {
            self.dyn_ltree[n].fc = 0;
        }
        for n in 0..D_CODES {
            self.dyn_dtree[n].fc = 0;
        }
        for n in 0..BL_CODES {
            self.bl_tree[n].fc = 0;
        }
        self.dyn_ltree[END_BLOCK].fc = 1;
        self.h.opt_len = 0;
        self.h.static_len = 0;
    }

    #[inline]
    pub fn tally_lit(&mut self, c: usize) {
        self.dyn_ltree[c].fc = self.dyn_ltree[c].fc.wrapping_add(1);
    }

    #[inline]
    pub fn tally_dist(&mut self, dist: usize, lc: usize) {
        let l = T.length_code[lc] as usize + LITERALS + 1;
        self.dyn_ltree[l].fc = self.dyn_ltree[l].fc.wrapping_add(1);
        let d = d_code(dist - 1);
        self.dyn_dtree[d].fc = self.dyn_dtree[d].fc.wrapping_add(1);
    }

    /// The 1.0.x `TRUNCATE_BLOCK` size estimate: 8 bits per symbol plus
    /// 5 + extra bits per distance, in bytes.
    pub fn truncate_estimate(&self, last_lit: usize) -> u64 {
        let mut out_length = last_lit as u64 * 8;
        for dcode in 0..D_CODES {
            out_length += self.dyn_dtree[dcode].fc as u64 * (5 + EXTRA_DBITS[dcode] as u64);
        }
        out_length >> 3
    }
}

#[inline]
fn smaller(tree: &[Ct], n: usize, m: usize, depth: &[u8]) -> bool {
    tree[n].fc < tree[m].fc || (tree[n].fc == tree[m].fc && depth[n] <= depth[m])
}

fn pqdownheap(h: &mut Heap, tree: &[Ct], mut k: usize) {
    let v = h.heap[k];
    let mut j = k << 1;
    while j <= h.heap_len {
        if j < h.heap_len && smaller(tree, h.heap[j + 1] as usize, h.heap[j] as usize, &h.depth) {
            j += 1;
        }
        if smaller(tree, v as usize, h.heap[j] as usize, &h.depth) {
            break;
        }
        h.heap[k] = h.heap[j];
        k = j;
        j <<= 1;
    }
    h.heap[k] = v;
}

fn gen_bitlen(h: &mut Heap, tree: &mut [Ct], max_code: i32, sd: &StaticDesc) {
    let max_length = sd.max_length as i32;
    let mut overflow = 0i32;
    for b in h.bl_count.iter_mut() {
        *b = 0;
    }
    tree[h.heap[h.heap_max] as usize].dl = 0;
    let mut hh = h.heap_max + 1;
    while hh < HEAP_SIZE {
        let n = h.heap[hh] as usize;
        let mut bits = tree[tree[n].dl as usize].dl as i32 + 1;
        if bits > max_length {
            bits = max_length;
            overflow += 1;
        }
        tree[n].dl = bits as u16;
        hh += 1;
        if n as i32 > max_code {
            continue;
        }
        h.bl_count[bits as usize] += 1;
        let mut xbits = 0u64;
        if n >= sd.extra_base {
            xbits = sd.extra[n - sd.extra_base] as u64;
        }
        let f = tree[n].fc as u64;
        h.opt_len = h.opt_len.wrapping_add(f * (bits as u64 + xbits));
        if let Some(st) = sd.stree {
            h.static_len = h.static_len.wrapping_add(f * (st[n].dl as u64 + xbits));
        }
    }
    if overflow == 0 {
        return;
    }
    loop {
        let mut bits = (max_length - 1) as usize;
        while h.bl_count[bits] == 0 {
            bits -= 1;
        }
        h.bl_count[bits] -= 1;
        h.bl_count[bits + 1] += 2;
        h.bl_count[max_length as usize] -= 1;
        overflow -= 2;
        if overflow <= 0 {
            break;
        }
    }
    let mut hh = HEAP_SIZE;
    let mut bits = max_length as usize;
    while bits != 0 {
        let mut n = h.bl_count[bits] as usize;
        while n != 0 {
            hh -= 1;
            let m = h.heap[hh] as usize;
            if m as i32 > max_code {
                continue;
            }
            if tree[m].dl as usize != bits {
                h.opt_len = h.opt_len.wrapping_add(
                    (bits as u64)
                        .wrapping_sub(tree[m].dl as u64)
                        .wrapping_mul(tree[m].fc as u64),
                );
                tree[m].dl = bits as u16;
            }
            n -= 1;
        }
        bits -= 1;
    }
}

fn gen_codes(tree: &mut [Ct], max_code: i32, bl_count: &[u16; MAX_BITS + 1]) {
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut code = 0u32;
    for bits in 1..=MAX_BITS {
        code = (code + bl_count[bits - 1] as u32) << 1;
        next_code[bits] = code as u16;
    }
    for n in 0..=(max_code.max(-1) as isize) {
        if n < 0 {
            break;
        }
        let n = n as usize;
        let len = tree[n].dl as usize;
        if len == 0 {
            continue;
        }
        tree[n].fc = bi_reverse(next_code[len] as u32, len as u32) as u16;
        next_code[len] = next_code[len].wrapping_add(1);
    }
}

/// `build_tree()`; returns `max_code`.
fn build_tree(h: &mut Heap, tree: &mut [Ct], sd: &StaticDesc) -> i32 {
    let elems = sd.elems;
    let mut max_code: i32 = -1;
    h.heap_len = 0;
    h.heap_max = HEAP_SIZE;
    for n in 0..elems {
        if tree[n].fc != 0 {
            h.heap_len += 1;
            h.heap[h.heap_len] = n as i32;
            max_code = n as i32;
            h.depth[n] = 0;
        } else {
            tree[n].dl = 0;
        }
    }
    while h.heap_len < 2 {
        let node = if max_code < 2 {
            max_code += 1;
            max_code as usize
        } else {
            0
        };
        h.heap_len += 1;
        h.heap[h.heap_len] = node as i32;
        tree[node].fc = 1;
        h.depth[node] = 0;
        h.opt_len = h.opt_len.wrapping_sub(1);
        if let Some(st) = sd.stree {
            h.static_len = h.static_len.wrapping_sub(st[node].dl as u64);
        }
    }
    let mut n = h.heap_len / 2;
    while n >= 1 {
        pqdownheap(h, tree, n);
        n -= 1;
    }
    let mut node = elems;
    loop {
        // pqremove
        let n = h.heap[1] as usize;
        h.heap[1] = h.heap[h.heap_len];
        h.heap_len -= 1;
        pqdownheap(h, tree, 1);
        let m = h.heap[1] as usize;
        h.heap_max -= 1;
        h.heap[h.heap_max] = n as i32;
        h.heap_max -= 1;
        h.heap[h.heap_max] = m as i32;
        tree[node].fc = tree[n].fc.wrapping_add(tree[m].fc);
        h.depth[node] = (if h.depth[n] >= h.depth[m] {
            h.depth[n]
        } else {
            h.depth[m]
        })
        .wrapping_add(1);
        tree[n].dl = node as u16;
        tree[m].dl = node as u16;
        h.heap[1] = node as i32;
        node += 1;
        pqdownheap(h, tree, 1);
        if h.heap_len < 2 {
            break;
        }
    }
    h.heap_max -= 1;
    h.heap[h.heap_max] = h.heap[1];
    gen_bitlen(h, tree, max_code, sd);
    let bl = h.bl_count;
    gen_codes(tree, max_code, &bl);
    max_code
}

fn scan_tree(bl_tree: &mut [Ct], tree: &mut [Ct], max_code: i32) {
    let mut prevlen: i32 = -1;
    let mut nextlen = tree[0].dl as i32;
    let mut count = 0;
    let (mut max_count, mut min_count) = (7, 4);
    if nextlen == 0 {
        max_count = 138;
        min_count = 3;
    }
    tree[(max_code + 1) as usize].dl = 0xffff;
    for n in 0..=max_code as usize {
        let curlen = nextlen;
        nextlen = tree[n + 1].dl as i32;
        count += 1;
        if count < max_count && curlen == nextlen {
            continue;
        } else if count < min_count {
            bl_tree[curlen as usize].fc = bl_tree[curlen as usize].fc.wrapping_add(count as u16);
        } else if curlen != 0 {
            if curlen != prevlen {
                bl_tree[curlen as usize].fc = bl_tree[curlen as usize].fc.wrapping_add(1);
            }
            bl_tree[REP_3_6].fc = bl_tree[REP_3_6].fc.wrapping_add(1);
        } else if count <= 10 {
            bl_tree[REPZ_3_10].fc = bl_tree[REPZ_3_10].fc.wrapping_add(1);
        } else {
            bl_tree[REPZ_11_138].fc = bl_tree[REPZ_11_138].fc.wrapping_add(1);
        }
        count = 0;
        prevlen = curlen;
        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        } else if curlen == nextlen {
            max_count = 6;
            min_count = 3;
        } else {
            max_count = 7;
            min_count = 4;
        }
    }
}

fn send_tree(p: &mut Pend, bl_tree: &[Ct], tree: &[Ct], max_code: i32) {
    let mut prevlen: i32 = -1;
    let mut nextlen = tree[0].dl as i32;
    let mut count = 0;
    let (mut max_count, mut min_count) = (7, 4);
    if nextlen == 0 {
        max_count = 138;
        min_count = 3;
    }
    for n in 0..=max_code as usize {
        let curlen = nextlen;
        nextlen = tree[n + 1].dl as i32;
        count += 1;
        if count < max_count && curlen == nextlen {
            continue;
        } else if count < min_count {
            loop {
                p.send_code(curlen as usize, bl_tree);
                count -= 1;
                if count == 0 {
                    break;
                }
            }
        } else if curlen != 0 {
            if curlen != prevlen {
                p.send_code(curlen as usize, bl_tree);
                count -= 1;
            }
            p.send_code(REP_3_6, bl_tree);
            p.send_bits((count - 3) as u32, 2);
        } else if count <= 10 {
            p.send_code(REPZ_3_10, bl_tree);
            p.send_bits((count - 3) as u32, 3);
        } else {
            p.send_code(REPZ_11_138, bl_tree);
            p.send_bits((count - 11) as u32, 7);
        }
        count = 0;
        prevlen = curlen;
        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        } else if curlen == nextlen {
            max_count = 6;
            min_count = 3;
        } else {
            max_count = 7;
            min_count = 4;
        }
    }
}

/// What `_tr_flush_block()` needs from the deflate state.
pub(super) struct BlockInput<'a> {
    /// the block's bytes in the window, or `None` when they are gone (`buf == NULL`)
    pub buf: Option<&'a [u8]>,
    pub stored_len: u64,
    pub last: bool,
    pub level: u8,
    pub fixed: bool,
    pub syms: usize,
    pub layout: SymLayout,
}

impl Trees {
    fn build_bl_tree(&mut self) -> usize {
        scan_tree(&mut self.bl_tree, &mut self.dyn_ltree, self.l_max);
        scan_tree(&mut self.bl_tree, &mut self.dyn_dtree, self.d_max);
        build_tree(&mut self.h, &mut self.bl_tree, &BL_DESC);
        let mut max_blindex = BL_CODES - 1;
        while max_blindex >= 3 {
            if self.bl_tree[BL_ORDER[max_blindex] as usize].dl != 0 {
                break;
            }
            max_blindex -= 1;
        }
        self.h.opt_len = self
            .h
            .opt_len
            .wrapping_add(3 * (max_blindex as u64 + 1) + 5 + 5 + 4);
        max_blindex
    }

    fn send_all_trees(&self, p: &mut Pend, lcodes: usize, dcodes: usize, blcodes: usize) {
        p.send_bits((lcodes - 257) as u32, 5);
        p.send_bits((dcodes - 1) as u32, 5);
        p.send_bits((blcodes - 4) as u32, 4);
        for rank in 0..blcodes {
            p.send_bits(self.bl_tree[BL_ORDER[rank] as usize].dl as u32, 3);
        }
        send_tree(p, &self.bl_tree, &self.dyn_ltree, lcodes as i32 - 1);
        send_tree(p, &self.bl_tree, &self.dyn_dtree, dcodes as i32 - 1);
    }

    /// `compress_block()`; the symbols are read from `pending_buf` as zlib does,
    /// while the bits are written into it.
    fn compress_block(p: &mut Pend, ltree: &[Ct], dtree: &[Ct], syms: usize, layout: SymLayout) {
        let mut sx = 0;
        if syms != 0 {
            loop {
                let (mut dist, mut lc) = layout.read(&p.buf, sx);
                sx += 1;
                if dist == 0 {
                    p.send_code(lc, ltree);
                } else {
                    let mut code = T.length_code[lc] as usize;
                    p.send_code(code + LITERALS + 1, ltree);
                    let extra = EXTRA_LBITS[code] as i32;
                    if extra != 0 {
                        lc -= T.base_length[code] as usize;
                        p.send_bits(lc as u32, extra);
                    }
                    dist -= 1;
                    code = d_code(dist);
                    p.send_code(code, dtree);
                    let extra = EXTRA_DBITS[code] as i32;
                    if extra != 0 {
                        dist = dist.wrapping_sub(T.base_dist[code] as usize);
                        p.send_bits(dist as u32, extra);
                    }
                }
                if sx >= syms {
                    break;
                }
            }
        }
        p.send_code(END_BLOCK, ltree);
    }

    /// `_tr_stored_block()` (1.0.x: through `copy_block()`, which also resets
    /// `last_eob_len`).
    pub fn stored_block(
        &mut self,
        p: &mut Pend,
        buf: Option<&[u8]>,
        stored_len: usize,
        last: bool,
    ) {
        p.send_bits((STORED_BLOCK << 1) + last as u32, 3);
        p.bi_windup();
        self.last_eob_len = 8;
        p.put_short(stored_len as u16);
        p.put_short(!(stored_len as u16));
        if let Some(b) = buf {
            if stored_len != 0 {
                let end = p.pending + stored_len;
                if end > p.buf.len() {
                    p.buf.resize(end, 0);
                }
                p.buf[p.pending..end].copy_from_slice(&b[..stored_len]);
            }
        }
        p.pending += stored_len;
    }

    /// `_tr_align()`. `legacy` is the 1.0.x–1.2.5 rule that adds a second empty
    /// static block when the decoder might not see the first one's end code
    /// within its 10-bit lookahead.
    pub fn align(&mut self, p: &mut Pend, legacy: bool) {
        let st = &T.static_ltree;
        p.send_bits(STATIC_TREES << 1, 3);
        p.send_code(END_BLOCK, st);
        p.bi_flush();
        if legacy {
            if 1 + self.last_eob_len + 10 - p.bi_valid < 9 {
                p.send_bits(STATIC_TREES << 1, 3);
                p.send_code(END_BLOCK, st);
                p.bi_flush();
            }
            self.last_eob_len = 7;
        }
    }

    /// `_tr_flush_block()`. The caller resets its symbol count afterwards
    /// (`init_block()`).
    pub fn flush_block(&mut self, p: &mut Pend, b: BlockInput<'_>) {
        let (mut opt_lenb, static_lenb);
        let mut max_blindex = 0;
        if b.level > 0 {
            self.l_max = build_tree(&mut self.h, &mut self.dyn_ltree, &L_DESC);
            self.d_max = build_tree(&mut self.h, &mut self.dyn_dtree, &D_DESC);
            max_blindex = self.build_bl_tree();
            opt_lenb = (self.h.opt_len.wrapping_add(3 + 7)) >> 3;
            static_lenb = (self.h.static_len.wrapping_add(3 + 7)) >> 3;
            // The macOS reference (1.2.12) compares stored blocks to
            // both tree sizes before forcing a fixed tree.
            if static_lenb <= opt_lenb || (b.fixed && !cfg!(target_os = "macos")) {
                opt_lenb = static_lenb;
            }
        } else {
            opt_lenb = b.stored_len + 5;
            static_lenb = opt_lenb;
        }
        if b.stored_len + 4 <= opt_lenb && b.buf.is_some() {
            self.stored_block(p, b.buf, b.stored_len as usize, b.last);
        } else if static_lenb == opt_lenb || b.fixed {
            p.send_bits((STATIC_TREES << 1) + b.last as u32, 3);
            Self::compress_block(p, &T.static_ltree, &T.static_dtree, b.syms, b.layout);
            self.last_eob_len = T.static_ltree[END_BLOCK].dl as i32;
        } else {
            p.send_bits((DYN_TREES << 1) + b.last as u32, 3);
            self.send_all_trees(
                p,
                self.l_max as usize + 1,
                self.d_max as usize + 1,
                max_blindex + 1,
            );
            Self::compress_block(p, &self.dyn_ltree, &self.dyn_dtree, b.syms, b.layout);
            self.last_eob_len = self.dyn_ltree[END_BLOCK].dl as i32;
        }
        self.init_block();
        if b.last {
            p.bi_windup();
        }
    }
}
