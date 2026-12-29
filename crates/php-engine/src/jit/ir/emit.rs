//! Shared OSR lowering. Scratch registers never hold a live SSA value at a
//! guard. Side exits can therefore use the same moves as ordinary phi edges.

use std::mem::MaybeUninit;

use super::graph::*;
use super::regalloc::*;
use crate::jit::abi::{self, ZvalAbi};
use crate::jit::arch::{LOOP_SCR0 as A, LOOP_SCR1 as B, LOOP_SCR2 as C, LOOP_SCR3 as D, *};
use crate::jit::{loop_jit::LoopEntryFn, memory::emit_code};
use crate::kernel::string::PhpStringHeader;
use crate::opcode::Opcode;
use crate::zval::{ZStr, Zval};

// The public string access path handles both inline and transferred buffers.
extern "C" fn string_data(s: &Zval) -> *const u8 {
    let Zval::Str(s) = s else { unreachable!() };
    s.as_bytes().as_ptr()
}

// A substring borrows its owner for the activation. Only an exit with a
// live slice needs to allocate the PHP string.
#[repr(C)]
pub(super) struct Slice {
    data: *const u8,
    len: usize,
    source: *const Zval,
    start: i64,
}

extern "C" fn substring(src: &Zval, start: i64, length: i64, out: *mut Slice) -> *mut Slice {
    let Zval::Str(s) = src else { unreachable!() };
    slice_range(src, s.as_bytes(), 0, start, length, out)
}

extern "C" fn subslice(src: &Slice, start: i64, length: i64, out: *mut Slice) -> *mut Slice {
    // SAFETY: the source descriptor borrows the same owner for this activation.
    let bytes = unsafe { std::slice::from_raw_parts(src.data, src.len) };
    slice_range(src.source, bytes, src.start, start, length, out)
}

// Both substr and the span functions clamp signed offsets and lengths.
#[inline]
fn window(n: usize, start: i64, length: i64) -> std::ops::Range<usize> {
    let n = n as i64;
    let start = if start < 0 {
        (n + start).max(0)
    } else {
        start.min(n)
    };
    let end = if length < 0 {
        (n + length).max(start)
    } else {
        start.saturating_add(length).min(n)
    };
    start as usize..end as usize
}

fn slice_range(
    src: *const Zval,
    bytes: &[u8],
    base: i64,
    start: i64,
    length: i64,
    out: *mut Slice,
) -> *mut Slice {
    let range = window(bytes.len(), start, length);
    let start = range.start as i64;
    let bytes = &bytes[range];
    // SAFETY: the allocator reserved one aligned descriptor for this definition.
    unsafe {
        out.write(Slice {
            data: bytes.as_ptr(),
            len: bytes.len(),
            source: src,
            start: base + start,
        })
    };
    out
}

extern "C" fn short_span<const ACCEPT: bool>(
    src: &Zval,
    packed: u64,
    offset: i64,
    length: i64,
) -> usize {
    let Zval::Str(s) = src else { unreachable!() };
    let bytes = &s.as_bytes()[window(s.len(), offset, length)];
    let [a, b, c, count, ..] = packed.to_le_bytes();
    match (ACCEPT, count) {
        (false, 1) => memchr::memchr(a, bytes).unwrap_or(bytes.len()),
        (false, 2) => memchr::memchr2(a, b, bytes).unwrap_or(bytes.len()),
        (false, 3) => memchr::memchr3(a, b, c, bytes).unwrap_or(bytes.len()),
        (true, 1) => {
            let word = u64::from_le_bytes([a; 8]);
            let (chunks, tail) = bytes.as_chunks::<8>();
            for (i, chunk) in chunks.iter().enumerate() {
                let diff = u64::from_le_bytes(*chunk) ^ word;
                if diff != 0 {
                    return i * 8 + diff.trailing_zeros() as usize / 8;
                }
            }
            chunks.len() * 8 + tail.iter().take_while(|&&x| x == a).count()
        }
        (true, 2) => bytes.iter().take_while(|&&x| x == a || x == b).count(),
        (true, 3) => bytes
            .iter()
            .take_while(|&&x| x == a || x == b || x == c)
            .count(),
        _ => unreachable!(),
    }
}

// Negative results replay INIT. A strict false comparison can consume a
// missing match directly, but an invalid offset must always raise in PHP.
extern "C" fn byte_position<const FOUND: bool>(src: &Zval, byte: u64, offset: i64) -> i64 {
    let Zval::Str(s) = src else { unreachable!() };
    let bytes = s.as_bytes();
    let start = if offset < 0 {
        bytes.len() as i64 + offset
    } else {
        offset
    };
    let Some(rest) = bytes.get(start as usize..) else {
        return -1;
    };
    let pos = memchr::memchr(byte as u8, rest);
    if FOUND {
        i64::from(pos.is_some())
    } else {
        pos.map_or(-1, |p| start + p as i64)
    }
}

extern "C" fn restore_slice(dst: &mut MaybeUninit<Zval>, view: &Slice) {
    // SAFETY: the borrowed source slot remains intact until all strings are staged.
    let Zval::Str(s) = (unsafe { &*view.source }) else {
        unreachable!()
    };
    dst.write(crate::builtins::string::substr_value(
        s,
        view.start,
        Some(view.len as i64),
    ));
}

extern "C" fn equal_bytes(x: *const u8, y: *const u8, len: usize) -> u64 {
    // SAFETY: both views have been checked for equal lengths and remain live.
    let (x, y) = unsafe {
        (
            std::slice::from_raw_parts(x, len),
            std::slice::from_raw_parts(y, len),
        )
    };
    u64::from(x == y)
}

extern "C" fn string_test(h: *const u8, nh: usize, n: *const u8, nn: usize, prefix: u64) -> u64 {
    // SAFETY: both views borrow a guarded string or one byte in the call packet.
    let (hay, needle) = unsafe {
        (
            std::slice::from_raw_parts(h, nh),
            std::slice::from_raw_parts(n, nn),
        )
    };
    u64::from(if prefix != 0 {
        hay.starts_with(needle)
    } else {
        memchr::memmem::find(hay, needle).is_some()
    })
}

extern "C" fn restore_string(dst: &mut MaybeUninit<Zval>, src: &Zval) {
    dst.write(src.clone());
}
extern "C" fn restore_byte(dst: &mut MaybeUninit<Zval>, byte: u64) {
    dst.write(Zval::Str(ZStr::one_byte(byte as u8)));
}
extern "C" fn commit_string(dst: &mut Zval, staged: &mut MaybeUninit<Zval>) {
    // SAFETY: the matching restore helper initialized this slot exactly once.
    *dst = unsafe { staged.assume_init_read() };
}

fn read(a: &mut Assembler, dst: Reg, src: Loc) {
    match src {
        Loc::Gpr(r) => {
            if r != dst {
                a.mov(dst, r);
            }
        }
        Loc::Stack(off) => a.ldr(dst, SP, off),
        Loc::Imm(bits) => a.mov_imm64(dst, bits),
        Loc::Fpr(r) => a.fmov_x_from_d(dst, r),
    }
}

fn write(a: &mut Assembler, dst: Loc, src: Reg) {
    match dst {
        Loc::Gpr(r) => {
            if r != src {
                a.mov(r, src);
            }
        }
        Loc::Stack(off) => a.str(src, SP, off),
        Loc::Fpr(r) => a.fmov_d_from_x(r, src),
        Loc::Imm(_) => unreachable!(),
    }
}

fn copy(a: &mut Assembler, dst: Loc, src: Loc) {
    match (dst, src) {
        (Loc::Fpr(d), Loc::Fpr(s)) => a.fmov_d(d, s),
        (Loc::Fpr(d), Loc::Stack(off)) => a.ldr_d(d, SP, off),
        (Loc::Stack(off), Loc::Fpr(s)) => a.str_d(s, SP, off),
        (Loc::Gpr(r), _) => read(a, r, src),
        (_, Loc::Gpr(r)) => write(a, dst, r),
        _ => {
            read(a, A, src);
            write(a, dst, A);
        }
    }
}

fn parallel_moves(a: &mut Assembler, mut moves: Vec<(Loc, Loc)>, scratch: u32) {
    moves.retain(|(dst, src)| dst != src);
    while !moves.is_empty() {
        if let Some(i) = moves
            .iter()
            .position(|(d, _)| !moves.iter().any(|(_, s)| s == d))
        {
            let (d, s) = moves.swap_remove(i);
            copy(a, d, s);
        } else {
            let saved = moves[0].0;
            copy(a, Loc::Stack(scratch), saved);
            for (_, src) in &mut moves {
                if *src == saved {
                    *src = Loc::Stack(scratch);
                }
            }
        }
    }
}

struct Emitter<'a> {
    a: Assembler,
    g: &'a Graph,
    plan: &'a Plan,
    labels: Vec<Label>,
    exits: Vec<(Label, &'a Snapshot)>,
    miss: Label,
}

pub(super) fn emit(g: &Graph, plan: &Plan) -> Option<LoopEntryFn> {
    let mut a = Assembler::new();
    let miss = a.label();
    let labels = g.blocks.iter().map(|_| a.label()).collect();
    a.emit_loop_prologue(plan.frame);
    a.str(ARG0, SP, VM);
    a.mov(LOOP_SLOTS, ARG1);
    a.str(ARG2, SP, LITERALS);
    a.str(ARG3, SP, OA);
    a.str(ARG4, SP, FI);
    a.mov(LOOP_TIMEOUT, ARG5);
    if !g.previous.is_empty() {
        a.str(LOOP_TIMEOUT, SP, ENTRY_BUDGET);
    }
    let mut e = Emitter {
        a,
        g,
        plan,
        labels,
        exits: vec![],
        miss,
    };
    e.block(&g.entry, Some(BlockId(0)));
    for (i, block) in g.blocks.iter().enumerate() {
        e.a.bind(e.labels[i]);
        if i == 0 {
            let poll = e.exit(&g.poll);
            e.a.cbz(LOOP_TIMEOUT, poll);
            e.a.sub_imm(LOOP_TIMEOUT, LOOP_TIMEOUT, 1);
        }
        e.block(block, Some(BlockId(i + 1)));
    }
    let done = e.a.label();
    for (label, state) in std::mem::take(&mut e.exits) {
        e.a.bind(label);
        e.materialize(state);
        e.a.mov_imm64(RET0, state.ip as u64);
        e.a.b(done);
    }
    e.a.bind(miss);
    e.a.mov_imm64(RET0, g.poll.ip as u64);
    e.a.bind(done);
    e.a.mov(RET1, LOOP_TIMEOUT);
    e.a.emit_loop_epilogue(plan.frame);
    let (ptr, _) = emit_code(e.a.finish()?)?;
    // SAFETY: the emitted entry implements the six-argument loop ABI and
    // returns the two-word LoopExit. RequestCode owns the executable range.
    Some(unsafe { std::mem::transmute::<*const u8, LoopEntryFn>(ptr) })
}

impl<'a> Emitter<'a> {
    fn exit(&mut self, state: &'a Snapshot) -> Label {
        if state.slots.is_empty() && state.ip == self.g.poll.ip {
            return self.miss;
        }
        let label = self.a.label();
        self.exits.push((label, state));
        label
    }

    fn edge(&mut self, edge: &'a Edge, fallthrough: Option<BlockId>) {
        match edge {
            Edge::Exit(state) => {
                let l = self.exit(state);
                self.a.b(l);
            }
            Edge::Jump(dest, args) => {
                let params = &self.g.blocks[dest.0].params;
                let loc = &self.plan.loc;
                let moves = params
                    .iter()
                    .zip(args)
                    .map(|(d, s)| (loc[d.0], loc[s.0]))
                    .collect();
                parallel_moves(&mut self.a, moves, self.plan.scratch);
                if dest.0 == 0 && fallthrough != Some(BlockId(0)) {
                    let a = &mut self.a;
                    // A slice definition reuses its descriptor on the next trip.
                    // Header-only recovery values cannot feed a slice expression.
                    for &p in params {
                        if self.g.ty(p) == Type::Slice {
                            let area = self.plan.area[p.0];
                            read(a, A, loc[p.0]);
                            for off in (0..std::mem::size_of::<Slice>() as u32).step_by(8) {
                                a.ldr(B, A, off);
                                a.str(B, SP, area + off);
                            }
                            a.add_imm(A, SP, area as u16);
                            write(a, loc[p.0], A);
                        }
                    }
                }
                if Some(*dest) != fallthrough {
                    self.a.b(self.labels[dest.0]);
                }
            }
        }
    }

    fn block(&mut self, b: &'a Block, fallthrough: Option<BlockId>) {
        let loc = &self.plan.loc;
        // Compare directly into the branch when neither outgoing edge
        // needs the boolean value. No flag-setting operation may intervene.
        let fused = b.branch.as_ref().and_then(|(test, _, _)| {
            if b.body.last() != Some(test) {
                return None;
            }
            let mut uses = 0;
            b.terminator_uses(|v| uses += usize::from(v == *test));
            let Kind::Binary(op, x, y) = self.g.values[test.0].kind else {
                return None;
            };
            (uses == 1)
                .then_some((op, x, y))
                .filter(|_| comparison(op).is_some())
        });
        for &id in &b.body[..b.body.len() - usize::from(fused.is_some())] {
            self.instruction(id);
        }
        if let Some((test, sense, edge)) = &b.branch {
            let direct = match edge {
                Edge::Exit(s) => Some(self.exit(s)),
                Edge::Jump(dest, _)
                    if dest.0 == 0
                        && self.g.blocks[0]
                            .params
                            .iter()
                            .any(|&p| self.g.ty(p) == Type::Slice) =>
                {
                    None
                }
                Edge::Jump(dest, args) => self.g.blocks[dest.0]
                    .params
                    .iter()
                    .zip(args)
                    .all(|(p, v)| loc[p.0] == loc[v.0])
                    .then_some(self.labels[dest.0]),
            };
            let label = direct.unwrap_or_else(|| self.a.label());
            let branch_true = *sense == direct.is_some();
            if let Some((op, x, y)) = fused {
                let cond = compare(&mut self.a, op, self.g.ty(x), loc[x.0], loc[y.0]);
                self.a
                    .b_cond(if branch_true { cond } else { cond.invert() }, label);
            } else {
                let r = input(&mut self.a, loc[test.0], A);
                if branch_true {
                    self.a.cbnz(r, label);
                } else {
                    self.a.cbz(r, label);
                }
            }
            if direct.is_none() {
                self.edge(edge, None);
                self.a.bind(label);
            }
        }
        if let Some(edge) = &b.next {
            self.edge(edge, fallthrough);
        }
    }

    fn instruction(&mut self, id: ValueId) {
        let v = &self.g.values[id.0];
        let slow = v.exit.as_ref().map(|s| self.exit(s));
        let abi = ZvalAbi::get();
        let loc = &self.plan.loc;
        let dst = loc[id.0];
        let a = &mut self.a;
        match v.kind {
            Kind::Param | Kind::Copy(_) => unreachable!(),
            Kind::Const(_) => {}
            Kind::GuardTag(slot, ty) => {
                a.ldrb_slot(A, LOOP_SLOTS, slot, C);
                guard(a, ty, self.miss);
            }
            Kind::GuardWritable(slot) => {
                a.ldrb_slot(A, LOOP_SLOTS, slot, C);
                a.cmp_w_imm(A, 32);
                a.b_cond(Cond::Hs, self.miss);
                let strings = (1 << abi.str_tag_limit) - 1;
                a.mov_imm64(B, u64::from(abi.scalar_tag_mask | strings));
                a.test_bit_zero(B, A, self.miss);
            }
            Kind::GuardSubstring(len) => {
                let size = input(a, loc[len.0], A);
                a.cmp_imm(size, 2);
                a.b_cond(Cond::Lo, slow.unwrap());
            }
            Kind::LoadSlot(slot) => {
                a.slot_addr(A, LOOP_SLOTS, slot);
                load_payload(a, v.ty, dst);
            }
            Kind::LoadByte(slot) => {
                a.slot_addr(ARG0, LOOP_SLOTS, slot);
                a.call_abs(CALL_TMP, super::build::interned_byte as *const () as usize);
                a.cmp_imm(RET0, 256);
                a.b_cond(Cond::Hs, self.miss);
                write(a, dst, RET0);
            }
            Kind::Literal(slot) => {
                a.ldr(A, SP, LITERALS);
                a.slot_addr(A, A, slot);
                write(a, dst, A);
            }
            Kind::VerifyCall(ip, ptr) => {
                a.ldr(ARG0, SP, OA);
                a.mov_imm64(ARG1, ip as u64);
                a.mov_imm64(ARG2, ptr as u64);
                a.call_abs(CALL_TMP, abi::jit_verify_fn_cache as *const () as usize);
                a.cbz(RET0, self.miss);
            }
            Kind::Property(ip, mask) => {
                resolve_property(a, ip, mask, self.miss);
                if mask != 0 {
                    a.str(RET0, SP, self.plan.area[id.0]);
                }
                a.mov(C, RET0);
                a.ldrb(A, C, 0);
                guard(a, v.ty, self.miss);
                a.mov(A, C);
                load_payload(a, v.ty, dst);
            }
            Kind::Len(s) => {
                read(a, A, loc[s.0]);
                if self.g.ty(s) == Type::Slice {
                    a.ldr(A, A, std::mem::offset_of!(Slice, len) as u32);
                } else {
                    a.ldr(A, A, 8);
                    a.ldr_w(A, A, std::mem::offset_of!(PhpStringHeader, len) as u32);
                }
                write(a, dst, A);
            }
            Kind::Data(s) => {
                if self.g.ty(s) == Type::Slice {
                    read(a, A, loc[s.0]);
                    a.ldr(A, A, std::mem::offset_of!(Slice, data) as u32);
                    write(a, dst, A);
                } else {
                    read(a, ARG0, loc[s.0]);
                    a.call_abs(CALL_TMP, string_data as *const () as usize);
                    write(a, dst, RET0);
                }
            }
            Kind::Ord(Bytes::Byte(x)) => debug_assert_eq!(dst, loc[x.0]),
            Kind::Ord(Bytes::View { data, len }) => {
                let n = input(a, loc[len.0], A);
                a.cmp_imm(n, 1);
                a.b_cond(Cond::Ne, slow.unwrap());
                let ptr = input(a, loc[data.0], A);
                a.ldrb(A, ptr, 0);
                write(a, dst, A);
            }
            Kind::Slice(s, start, length) => {
                read(a, ARG0, loc[s.0]);
                read(a, ARG1, loc[start.0]);
                read(
                    a,
                    ARG2,
                    length.map_or(Loc::Imm(i64::MAX as u64), |v| loc[v.0]),
                );
                a.add_imm(ARG3, SP, self.plan.area[id.0] as u16);
                let helper = if self.g.ty(s) == Type::Slice {
                    subslice as *const ()
                } else {
                    substring as *const ()
                };
                a.call_abs(CALL_TMP, helper as usize);
                write(a, dst, RET0);
            }
            Kind::LiteralEq {
                data,
                len,
                width,
                bits,
            } => {
                let done = a.label();
                let n = input(a, loc[len.0], B);
                a.mov_imm64(A, 0);
                a.cmp_imm(n, u16::from(width));
                a.b_cond(Cond::Ne, done);
                let ptr = input(a, loc[data.0], B);
                match width {
                    1 => a.ldrb(A, ptr, 0),
                    2 => a.ldrh(A, ptr, 0),
                    4 => a.ldr_w(A, ptr, 0),
                    8 => a.ldr(A, ptr, 0),
                    _ => unreachable!(),
                }
                a.mov_imm64(B, bits);
                a.cmp(A, B);
                a.cset(A, Cond::Eq);
                a.bind(done);
                write(a, dst, A);
            }
            Kind::StringTest {
                haystack,
                needle,
                prefix,
            } => {
                for (view, ptr, len, off) in
                    [(haystack, ARG0, ARG1, OFFSET), (needle, ARG2, ARG3, LENGTH)]
                {
                    match view {
                        Bytes::Byte(x) => {
                            read(a, A, loc[x.0]);
                            a.strb(A, SP, off);
                            a.add_imm(ptr, SP, off as u16);
                            a.mov_imm64(len, 1);
                        }
                        Bytes::View { data, len: n } => {
                            read(a, ptr, loc[data.0]);
                            read(a, len, loc[n.0]);
                        }
                    }
                }
                a.mov_imm64(ARG4, u64::from(prefix));
                a.call_abs(CALL_TMP, string_test as *const () as usize);
                write(a, dst, RET0);
            }
            Kind::StringEq(x, y) => {
                let unequal = a.label();
                let done = a.label();
                match (x, y) {
                    (Bytes::View { data, len }, Bytes::Byte(byte))
                    | (Bytes::Byte(byte), Bytes::View { data, len }) => {
                        let n = input(a, loc[len.0], A);
                        a.cmp_imm(n, 1);
                        a.b_cond(Cond::Ne, unequal);
                        let ptr = input(a, loc[data.0], A);
                        a.ldrb(A, ptr, 0);
                        let r = input(a, loc[byte.0], B);
                        a.cmp(A, r);
                        a.cset(A, Cond::Eq);
                    }
                    (Bytes::View { data: x, len: nx }, Bytes::View { data: y, len: ny }) => {
                        read(a, ARG2, loc[nx.0]);
                        let n = input(a, loc[ny.0], A);
                        a.cmp(ARG2, n);
                        a.b_cond(Cond::Ne, unequal);
                        read(a, ARG0, loc[x.0]);
                        read(a, ARG1, loc[y.0]);
                        a.call_abs(CALL_TMP, equal_bytes as *const () as usize);
                        if A != RET0 {
                            a.mov(A, RET0);
                        }
                    }
                    _ => unreachable!(),
                }
                a.b(done);
                a.bind(unequal);
                a.mov_imm64(A, 0);
                a.bind(done);
                write(a, dst, A);
            }
            Kind::Mask(words) => {
                let off = self.plan.area[id.0];
                for (i, bits) in words.into_iter().enumerate() {
                    a.mov_imm64(A, bits);
                    a.str(A, SP, off + 8 * i as u32);
                }
                a.add_imm(A, SP, off as u16);
                write(a, dst, A);
            }
            Kind::ArrayCount(source) => {
                array_argument(a, source, self.miss);
                a.call_abs(CALL_TMP, abi::jit_array_count as *const () as usize);
                a.tbnz(RET0, 63, self.miss);
                write(a, dst, RET0);
            }
            Kind::PackedData(source) => {
                array_argument(a, source, self.miss);
                a.call_abs(CALL_TMP, abi::jit_packed_read_view as *const () as usize);
                a.cbz(RET0, self.miss);
                a.str(RET1, SP, self.plan.area[id.0]);
                write(a, dst, RET0);
            }
            Kind::PackedLen(data) => {
                a.ldr(A, SP, self.plan.area[data.0]);
                write(a, dst, A);
            }
            Kind::IssetOffset { len, index } => {
                // Translate [-len, len) to [0, 2*len) modulo 2^64. String
                // lengths fit in u32, so the unsigned test covers even INT_MIN.
                read(a, A, loc[index.0]);
                read(a, B, loc[len.0]);
                a.add(A, A, B);
                a.add(B, B, B);
                a.cmp(A, B);
                a.cset(A, Cond::Lo);
                write(a, dst, A);
            }
            Kind::CheckedOffset { len, index } => {
                read(a, A, loc[index.0]);
                let size = input(a, loc[len.0], B);
                let positive = a.label();
                a.tbz(A, 63, positive);
                a.add(A, A, size);
                a.bind(positive);
                a.cmp(A, size);
                a.b_cond(Cond::Hs, slow.unwrap());
                write(a, dst, A);
            }
            Kind::Fetch { data, len, index } => {
                let offset = input(a, loc[index.0], A);
                if let Some(miss) = slow {
                    let size = input(a, loc[len.0], B);
                    a.cmp(offset, size);
                    a.b_cond(Cond::Hs, miss);
                }
                let base = input(a, loc[data.0], B);
                if v.ty == Type::Byte {
                    a.add(A, offset, base);
                    a.ldrb(A, A, 0);
                } else {
                    a.add_lsl(B, base, offset, 4);
                    a.ldrb(A, B, 0);
                    guard(a, v.ty, slow.unwrap());
                    if v.ty == Type::StrPtr {
                        write(a, dst, B);
                        return;
                    }
                    a.ldr(A, B, 8);
                }
                write(a, dst, A);
            }
            Kind::AsciiCase { byte, upper } => {
                read(a, A, loc[byte.0]);
                // Unsigned subtraction excludes bytes on both sides of the range.
                a.sub_imm(B, A, u16::from(if upper { b'a' } else { b'A' }));
                a.cmp_imm(B, 26);
                a.cset(B, Cond::Lo);
                a.lsl_imm(B, B, 5);
                a.eor(A, A, B);
                write(a, dst, A);
            }
            Kind::ToInt(x) => {
                match self.g.ty(x) {
                    Type::Byte => {
                        read(a, A, loc[x.0]);
                        a.sub_imm(A, A, u16::from(b'0'));
                        a.cmp_imm(A, 10);
                        let digit = a.label();
                        a.b_cond(Cond::Lo, digit);
                        a.mov_imm64(A, 0);
                        a.bind(digit);
                    }
                    Type::Bool => read(a, A, loc[x.0]),
                    Type::Float => {
                        copy(a, Loc::Fpr(FSCR0), loc[x.0]);
                        a.f64_to_i64_checked(A, FSCR0, FSCR1, B, slow.unwrap());
                    }
                    _ => unreachable!(),
                }
                write(a, dst, A);
            }
            Kind::Unary(op, src) => {
                read(a, A, loc[src.0]);
                if op == Opcode::BwNot {
                    a.mvn(A, A);
                } else if self.g.ty(src) == Type::Float {
                    // Discard the sign bit so ±0.0 are 0, ±Inf are 0xFFE0..., and
                    // any NaN is strictly greater and replays PHP 8.5's warning.
                    a.adds(A, A, A);
                    a.mov_imm64(B, 0xFFE0_0000_0000_0000);
                    a.cmp(A, B);
                    a.b_cond(Cond::Hi, slow.unwrap());
                    a.cmp_imm(A, 0);
                    a.cset(
                        A,
                        if op == Opcode::Bool {
                            Cond::Ne
                        } else {
                            Cond::Eq
                        },
                    );
                } else {
                    a.cmp_imm(
                        A,
                        if self.g.ty(src) == Type::Byte {
                            b'0' as u16
                        } else {
                            0
                        },
                    );
                    a.cset(
                        A,
                        if op == Opcode::Bool {
                            Cond::Ne
                        } else {
                            Cond::Eq
                        },
                    );
                }
                write(a, dst, A);
            }
            Kind::ToFloat(x) => {
                let r = input(a, loc[x.0], A);
                a.scvtf_d_x(FSCR0, r);
                copy(a, dst, Loc::Fpr(FSCR0));
            }
            Kind::Binary(op, x, y) => {
                if v.ty == Type::Bool {
                    let cond = compare(a, op, self.g.ty(x), loc[x.0], loc[y.0]);
                    a.cset(A, cond);
                    write(a, dst, A);
                } else if v.ty == Type::Float {
                    copy(a, Loc::Fpr(FSCR0), loc[x.0]);
                    copy(a, Loc::Fpr(FSCR1), loc[y.0]);
                    match op {
                        Opcode::Add => a.fadd_d(FSCR0, FSCR0, FSCR1),
                        Opcode::Sub => a.fsub_d(FSCR0, FSCR0, FSCR1),
                        Opcode::Mul => a.fmul_d(FSCR0, FSCR0, FSCR1),
                        Opcode::Div => {
                            a.fcmp_zero_test(FSCR1, A);
                            a.b_cond(Cond::Eq, slow.unwrap());
                            a.fdiv_d(FSCR0, FSCR0, FSCR1);
                        }
                        _ => unreachable!(),
                    }
                    copy(a, dst, Loc::Fpr(FSCR0));
                } else {
                    binary(a, op, loc[x.0], loc[y.0], dst, slow);
                }
            }
            Kind::Scan(search, s, pattern, offset, length) => {
                // Inputs and the deopt snapshot occupy preserved registers
                // or spills. No argument register can destroy a later input.
                read(a, ARG0, loc[s.0]);
                read(a, ARG1, loc[pattern.0]);
                match search {
                    Search::AcceptBytes | Search::StopBytes => {
                        read(a, ARG2, offset.map_or(Loc::Imm(0), |x| loc[x.0]));
                        read(
                            a,
                            ARG3,
                            length.map_or(Loc::Imm(i64::MAX as u64), |x| loc[x.0]),
                        );
                        let helper = if search == Search::AcceptBytes {
                            short_span::<true> as *const ()
                        } else {
                            short_span::<false> as *const ()
                        };
                        a.call_abs(CALL_TMP, helper as usize);
                        write(a, dst, RET0);
                        return;
                    }
                    Search::Position | Search::Found if self.g.ty(pattern) == Type::Byte => {
                        read(a, ARG2, offset.map_or(Loc::Imm(0), |x| loc[x.0]));
                        let helper = if search == Search::Found {
                            byte_position::<true> as *const ()
                        } else {
                            byte_position::<false> as *const ()
                        };
                        a.call_abs(CALL_TMP, helper as usize);
                        a.tbnz(RET0, 63, slow.unwrap());
                        write(a, dst, RET0);
                        return;
                    }
                    Search::Position | Search::Found => {
                        numeric_arg(a, ARG2, OFFSET, offset.map(|x| loc[x.0]));
                        a.add_imm(ARG3, SP, OUTPUT as u16);
                        a.call_abs(CALL_TMP, abi::jit_strpos as *const () as usize);
                        a.cbz(RET0, slow.unwrap());
                        a.ldrb(A, SP, OUTPUT);
                        a.cmp_w_imm(A, u16::from(abi.tag_long));
                        if search == Search::Found {
                            a.cset(A, Cond::Eq);
                            write(a, dst, A);
                            return;
                        }
                        // A consumer expecting a position must replay false
                        // with the original arguments intact.
                        a.b_cond(Cond::Ne, slow.unwrap());
                    }
                    Search::Compare { insensitive } => {
                        numeric_arg(a, ARG2, OFFSET, offset.map(|x| loc[x.0]));
                        numeric_arg(a, ARG3, LENGTH, length.map(|x| loc[x.0]));
                        if let Some(flag) = insensitive {
                            a.mov_imm64(A, abi.raw_bool_false[0]);
                            a.mov_imm64(D, abi.raw_bool_false[1]);
                            a.stp(A, D, SP, CASE_FLAG as i32);
                            read(a, A, loc[flag.0]);
                            a.strb(A, SP, CASE_FLAG + abi.bool_byte_offset);
                            a.add_imm(ARG4, SP, CASE_FLAG as u16);
                        } else {
                            a.mov_imm64(ARG4, 0);
                        }
                        a.add_imm(ARG5, SP, OUTPUT as u16);
                        a.call_abs(CALL_TMP, abi::jit_substr_compare as *const () as usize);
                        a.cbz(RET0, slow.unwrap());
                    }
                    Search::Span { accept } => {
                        numeric_arg(a, ARG2, OFFSET, offset.map(|x| loc[x.0]));
                        numeric_arg(a, ARG3, LENGTH, length.map(|x| loc[x.0]));
                        a.mov_imm64(ARG4, u64::from(accept));
                        a.add_imm(ARG5, SP, OUTPUT as u16);
                        a.call_abs(CALL_TMP, abi::jit_strspn_mask256 as *const () as usize);
                        a.cbz(RET0, slow.unwrap());
                    }
                }
                a.ldr(A, SP, OUTPUT + 8);
                write(a, dst, A);
            }
        }
    }

    fn materialize(&mut self, s: &Snapshot) {
        if s.slots.iter().any(|(_, id)| self.g.previous.contains(id)) {
            let started = self.a.label();
            let done = self.a.label();
            // The poll runs before decrementing the budget. All instruction
            // exits run afterwards. No per-iteration flag store is needed.
            self.a.ldr(A, SP, ENTRY_BUDGET);
            if !std::ptr::eq(s, &self.g.poll) {
                self.a.sub_imm(A, A, 1);
            }
            self.a.cmp(A, LOOP_TIMEOUT);
            self.a.b_cond(Cond::Ne, started);
            self.materialize_slots(s, true);
            self.a.b(done);
            self.a.bind(started);
            self.materialize_slots(s, false);
            self.a.bind(done);
        } else {
            self.materialize_slots(s, false);
        }
    }

    fn materialize_slots(&mut self, s: &Snapshot, first: bool) {
        let a = &mut self.a;
        let abi = ZvalAbi::get();
        let mut strings = Vec::new();
        for &(slot, id) in &s.slots {
            if first && self.g.previous.contains(&id) {
                continue;
            }
            let ty = self.g.ty(id);
            read(a, A, self.plan.loc[id.0]);
            let slot = match slot {
                Slot::Local(slot) => slot,
                Slot::Property(initial) => {
                    // The preheader verified the exact tag. Commit only
                    // the payload before calling any string helpers.
                    a.ldr(C, SP, self.plan.area[initial.0]);
                    match ty {
                        Type::Int => a.str(A, C, 8),
                        Type::Bool => a.strb(A, C, abi.bool_byte_offset),
                        _ => unreachable!(),
                    }
                    continue;
                }
            };
            match ty {
                Type::Int | Type::Float => {
                    a.mov_imm64(
                        B,
                        if ty == Type::Int {
                            abi.raw_long_tag_word
                        } else {
                            abi.raw_double_tag_word
                        },
                    );
                    a.stp_slot(B, A, LOOP_SLOTS, slot, C);
                }
                Type::Bool => {
                    a.slot_addr(C, LOOP_SLOTS, slot);
                    a.mov_imm64(B, abi.raw_bool_false[0]);
                    a.mov_imm64(D, abi.raw_bool_false[1]);
                    a.stp(B, D, C, 0);
                    a.strb(A, C, abi.bool_byte_offset);
                }
                Type::Byte | Type::StrPtr | Type::Slice => {
                    let off = self.plan.scratch + strings.len() as u32 * 16;
                    a.str(A, SP, off);
                    strings.push((slot, ty, off));
                }
                Type::Any => unreachable!(),
            }
        }
        // Stage owned results before replacing any borrowed source slot.
        // This also handles self-assignment, swaps and slices of overwritten CVs.
        for &(_, ty, off) in &strings {
            a.add_imm(ARG0, SP, off as u16);
            a.ldr(ARG1, SP, off);
            let helper = match ty {
                Type::Byte => restore_byte as *const (),
                Type::Slice => restore_slice as *const (),
                _ => restore_string as *const (),
            };
            a.call_abs(CALL_TMP, helper as usize);
        }
        for (slot, _, off) in strings {
            a.slot_addr(ARG0, LOOP_SLOTS, slot);
            a.add_imm(ARG1, SP, off as u16);
            a.call_abs(CALL_TMP, commit_string as *const () as usize);
        }
    }
}

fn resolve_property(a: &mut Assembler, ip: usize, mask: u32, miss: Label) {
    a.ldr(ARG0, SP, VM);
    a.ldr(ARG1, SP, FI);
    a.ldr(ARG2, SP, OA);
    a.mov_imm64(ARG3, ip as u64);
    a.mov_imm64(ARG4, u64::from(mask));
    a.call_abs(CALL_TMP, super::build::resolve as *const () as usize);
    a.cbz(RET0, miss);
}

fn array_argument(a: &mut Assembler, source: ArraySource, miss: Label) {
    match source {
        ArraySource::Local(slot) => a.slot_addr(ARG0, LOOP_SLOTS, slot),
        ArraySource::Property(ip) => {
            resolve_property(a, ip, 0, miss);
            // The array helpers also accept references. Require a plain
            // property here so a different owner cannot supply the view.
            a.mov(ARG0, RET0);
            a.ldrb(A, ARG0, 0);
            a.cmp_w_imm(A, u16::from(ZvalAbi::get().tag_arr));
            a.b_cond(Cond::Ne, miss);
        }
    }
}

fn guard(a: &mut Assembler, ty: Type, miss: Label) {
    let abi = ZvalAbi::get();
    let tag = match ty {
        Type::Int => abi.tag_long,
        Type::Float => abi.tag_double,
        Type::Bool => abi.tag_bool,
        Type::StrPtr => {
            a.cmp_w_imm(A, u16::from(abi.str_tag_limit));
            a.b_cond(Cond::Hs, miss);
            return;
        }
        Type::Any => {
            a.cmp_w_imm(A, 32);
            a.b_cond(Cond::Hs, miss);
            a.mov_imm64(B, u64::from(abi.scalar_tag_mask));
            a.test_bit_zero(B, A, miss);
            return;
        }
        Type::Byte | Type::Slice => unreachable!(),
    };
    a.cmp_w_imm(A, u16::from(tag));
    a.b_cond(Cond::Ne, miss);
}

fn load_payload(a: &mut Assembler, ty: Type, dst: Loc) {
    match ty {
        Type::Int | Type::Float => a.ldr(A, A, 8),
        Type::Bool => a.ldrb(A, A, ZvalAbi::get().bool_byte_offset),
        Type::StrPtr => {}
        _ => unreachable!(),
    }
    write(a, dst, A);
}

fn numeric_arg(a: &mut Assembler, reg: Reg, off: u32, value: Option<Loc>) {
    if let Some(v) = value {
        read(a, A, v);
        a.mov_imm64(B, ZvalAbi::get().raw_long_tag_word);
        a.stp(B, A, SP, off as i32);
        a.add_imm(reg, SP, off as u16);
    } else {
        a.mov_imm64(reg, 0);
    }
}

fn input(a: &mut Assembler, x: Loc, scratch: Reg) -> Reg {
    if let Loc::Gpr(r) = x {
        r
    } else {
        read(a, scratch, x);
        scratch
    }
}

fn comparison(op: Opcode) -> Option<Cond> {
    use Opcode::*;
    Some(match op {
        IsEqual | IsIdentical => Cond::Eq,
        IsNotEqual | IsNotIdentical => Cond::Ne,
        IsSmaller => Cond::Lt,
        IsSmallerOrEqual => Cond::Le,
        _ => return None,
    })
}

fn compare(a: &mut Assembler, op: Opcode, ty: Type, x: Loc, y: Loc) -> Cond {
    if ty == Type::Float {
        copy(a, Loc::Fpr(FSCR0), x);
        copy(a, Loc::Fpr(FSCR1), y);
        return a.fcmp_cond(op, FSCR0, FSCR1, A, B).unwrap();
    }
    let lhs = input(a, x, A);
    if let Loc::Imm(n) = y
        && n < 4096
    {
        a.cmp_imm(lhs, n as u16);
    } else {
        let rhs = input(a, y, B);
        a.cmp(lhs, rhs);
    }
    comparison(op).unwrap()
}

fn binary(a: &mut Assembler, op: Opcode, x: Loc, y: Loc, dst: Loc, slow: Option<Label>) {
    use Opcode::*;
    let out = if let Loc::Gpr(r) = dst { r } else { A };
    let lhs = input(a, x, A);
    let imm = match y {
        Loc::Imm(n) if n < 4096 => Some(n as u16),
        _ => None,
    };
    match op {
        Add | Sub => {
            match (op, imm) {
                (Add, Some(n)) => a.adds_imm(out, lhs, n),
                (Sub, Some(n)) => a.subs_imm(out, lhs, n),
                _ => {
                    let r = input(a, y, B);
                    if op == Add {
                        a.adds(out, lhs, r);
                    } else {
                        a.subs(out, lhs, r);
                    }
                }
            }
            a.b_cond(Cond::Vs, slow.unwrap());
        }
        Mul => {
            let r = input(a, y, B);
            a.mul_checked(out, lhs, r, C, D, A, slow.unwrap());
        }
        Mod => {
            read(a, A, x);
            read(a, B, y);
            a.smod_checked(A, A, B, C, slow.unwrap());
            write(a, dst, A);
            return;
        }
        Sl | Sr if slow.is_none() => {
            // Zero shifts became copies. PHP saturates the shift count
            // instead of masking it to the low six bits.
            let Loc::Imm(n) = y else { unreachable!() };
            if op == Sr {
                a.asr_imm(out, lhs, n.min(63) as u8);
            } else if n >= 64 {
                a.mov_imm64(out, 0);
            } else {
                a.lsl_imm(out, lhs, n as u8);
            }
        }
        Sl | Sr => {
            read(a, A, x);
            read(a, B, y);
            let small = a.label();
            let done = a.label();
            a.cmp_imm(B, 64);
            a.b_cond(Cond::Lo, small);
            a.tbnz(B, 63, slow.unwrap());
            if op == Sl {
                a.mov_imm64(A, 0);
            } else {
                a.asr_imm(A, A, 63);
            }
            a.b(done);
            a.bind(small);
            if op == Sl {
                a.lslv(A, A, B);
            } else {
                a.asrv(A, A, B);
            }
            a.bind(done);
            write(a, dst, A);
            return;
        }
        BwAnd if matches!(y, Loc::Imm(mask) if a.and_immediate(out, lhs, mask)) => {}
        BwAnd | BwOr | BwXor => {
            let r = input(a, y, B);
            match op {
                BwAnd => a.and(out, lhs, r),
                BwOr => a.orr(out, lhs, r),
                _ => a.eor(out, lhs, r),
            }
        }
        _ => unreachable!(),
    }
    write(a, dst, out);
}
