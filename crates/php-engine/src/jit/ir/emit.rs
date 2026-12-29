//! Shared OSR lowering. Scratch registers never hold a live SSA value at a
//! guard. Side exits can therefore use the same moves as ordinary phi edges.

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

extern "C" fn restore_string(dst: &mut Zval, src: &Zval) {
    *dst = src.clone();
}
extern "C" fn restore_byte(dst: &mut Zval, byte: u64) {
    *dst = Zval::Str(ZStr::one_byte(byte as u8));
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
            (uses == 1).then_some((comparison(op)?, loc[x.0], loc[y.0]))
        });
        for &id in &b.body[..b.body.len() - usize::from(fused.is_some())] {
            self.instruction(id);
        }
        if let Some((test, sense, edge)) = &b.branch {
            let direct = match edge {
                Edge::Exit(s) => Some(self.exit(s)),
                Edge::Jump(dest, args) => self.g.blocks[dest.0]
                    .params
                    .iter()
                    .zip(args)
                    .all(|(p, v)| loc[p.0] == loc[v.0])
                    .then_some(self.labels[dest.0]),
            };
            let label = direct.unwrap_or_else(|| self.a.label());
            let branch_true = *sense == direct.is_some();
            if let Some((cond, x, y)) = fused {
                compare(&mut self.a, x, y);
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
            Kind::Property(ip) => {
                a.ldr(ARG0, SP, VM);
                a.ldr(ARG1, SP, FI);
                a.ldr(ARG2, SP, OA);
                a.mov_imm64(ARG3, ip as u64);
                a.call_abs(CALL_TMP, super::build::resolve as *const () as usize);
                a.cbz(RET0, self.miss);
                a.mov(C, RET0);
                a.ldrb(A, C, 0);
                guard(a, v.ty, self.miss);
                a.mov(A, C);
                load_payload(a, v.ty, dst);
            }
            Kind::Len(s) => {
                read(a, A, loc[s.0]);
                a.ldr(A, A, 8);
                a.ldr_w(A, A, std::mem::offset_of!(PhpStringHeader, len) as u32);
                write(a, dst, A);
            }
            Kind::Data(s) => {
                read(a, ARG0, loc[s.0]);
                a.call_abs(CALL_TMP, string_data as *const () as usize);
                write(a, dst, RET0);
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
            Kind::PackedData(slot) => {
                a.slot_addr(ARG0, LOOP_SLOTS, slot);
                a.call_abs(CALL_TMP, abi::jit_packed_read_view as *const () as usize);
                a.cbz(RET0, self.miss);
                a.str(RET1, SP, self.plan.area[id.0]);
                write(a, dst, RET0);
            }
            Kind::PackedLen(data) => {
                a.ldr(A, SP, self.plan.area[data.0]);
                write(a, dst, A);
            }
            Kind::Fetch { data, len, index } => {
                read(a, A, loc[index.0]);
                read(a, B, loc[len.0]);
                a.cmp(A, B);
                a.b_cond(Cond::Hs, slow.unwrap());
                read(a, B, loc[data.0]);
                if v.ty == Type::Byte {
                    a.add(A, A, B);
                    a.ldrb(A, A, 0);
                } else {
                    a.add_lsl(B, B, A, 4);
                    a.ldrb(A, B, 0);
                    a.cmp_w_imm(A, u16::from(abi.slot_tag_long));
                    a.b_cond(Cond::Ne, slow.unwrap());
                    a.ldr(A, B, 8);
                }
                write(a, dst, A);
            }
            Kind::Unary(op, src) => {
                read(a, A, loc[src.0]);
                if op == Opcode::BwNot {
                    a.mvn(A, A);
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
            Kind::Binary(op, x, y) => {
                if v.ty == Type::Float {
                    copy(a, Loc::Fpr(FSCR0), loc[x.0]);
                    copy(a, Loc::Fpr(FSCR1), loc[y.0]);
                    match op {
                        Opcode::Add => a.fadd_d(FSCR0, FSCR0, FSCR1),
                        Opcode::Sub => a.fsub_d(FSCR0, FSCR0, FSCR1),
                        Opcode::Mul => a.fmul_d(FSCR0, FSCR0, FSCR1),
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
                numeric_arg(a, ARG2, OFFSET, offset.map(|x| loc[x.0]));
                match search {
                    Search::Position => {
                        a.add_imm(ARG3, SP, OUTPUT as u16);
                        a.call_abs(CALL_TMP, abi::jit_strpos as *const () as usize);
                        a.cbz(RET0, slow.unwrap());
                        // Specialize the integer arm. A false result replays
                        // the pure call with its original arguments intact.
                        a.ldrb(A, SP, OUTPUT);
                        a.cmp_w_imm(A, u16::from(abi.tag_long));
                        a.b_cond(Cond::Ne, slow.unwrap());
                    }
                    Search::Span { accept } => {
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
        let a = &mut self.a;
        let abi = ZvalAbi::get();
        let mut strings = Vec::new();
        for &(slot, id) in &s.slots {
            let ty = self.g.ty(id);
            read(a, A, self.plan.loc[id.0]);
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
                Type::Byte | Type::StrPtr => {
                    let off = self.plan.scratch + strings.len() as u32 * 8;
                    a.str(A, SP, off);
                    strings.push((slot, ty, off));
                }
                Type::Any => unreachable!(),
            }
        }
        // Finish all register reads before taking ownership of string TMPs.
        for (slot, ty, off) in strings {
            a.slot_addr(ARG0, LOOP_SLOTS, slot);
            a.ldr(ARG1, SP, off);
            let helper = if ty == Type::Byte {
                restore_byte as *const ()
            } else {
                restore_string as *const ()
            };
            a.call_abs(CALL_TMP, helper as usize);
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
        Type::Byte => unreachable!(),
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

fn compare(a: &mut Assembler, x: Loc, y: Loc) {
    let lhs = input(a, x, A);
    if let Loc::Imm(n) = y
        && n < 4096
    {
        a.cmp_imm(lhs, n as u16);
    } else {
        let rhs = input(a, y, B);
        a.cmp(lhs, rhs);
    }
}

fn binary(a: &mut Assembler, op: Opcode, x: Loc, y: Loc, dst: Loc, slow: Option<Label>) {
    use Opcode::*;
    let out = if let Loc::Gpr(r) = dst { r } else { A };
    if let Some(cond) = comparison(op) {
        compare(a, x, y);
        a.cset(out, cond);
        write(a, dst, out);
        return;
    }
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
        Mod | Sl | Sr => {
            read(a, A, x);
            read(a, B, y);
            if op == Mod {
                a.smod_checked(A, A, B, C, slow.unwrap());
            } else {
                // Negative and large shifts use the interpreter's PHP rules.
                a.cmp_imm(B, 64);
                a.b_cond(Cond::Hs, slow.unwrap());
                if op == Sl {
                    a.lslv(A, A, B);
                } else {
                    a.asrv(A, A, B);
                }
            }
            write(a, dst, A);
            return;
        }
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
