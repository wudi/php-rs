//! Unboxed entry and call boundaries. Function exits always restart the
//! outer VM call, so a guard needs no local materialization.
use super::*;
use crate::jit::arch::{FUNC_SCR0 as X, FUNC_SCR1 as Y, FUNC_SCR2 as Z};
use crate::jit::ir::func::Target;
use crate::object::oflags;

const ARGS: [Reg; 4] = [ARG2, ARG3, ARG4, ARG5];

pub(in crate::jit::ir) fn emit_function(
    g: &Graph,
    plan: &Plan,
    _func: &crate::func::Func,
    _oa: &crate::opcode::OpArray,
) -> Option<*const u8> {
    let f = g.function.as_ref()?;
    let mut e = emitter(g, plan);
    let a = &mut e.a;
    a.bind(e.entry);
    // The short factory frame saves two registers and has no spill or
    // parallel-move area. Use it only when the scan proves that is enough.
    let compact = f.factory
        && g.blocks.iter().all(|b| b.params.is_empty())
        && plan.loc.iter().all(|l| match l {
            Loc::Imm(_) => true,
            Loc::Gpr(r) => [FACTORY_D, FACTORY_LEFT].contains(r) || LOOP_TMP_GPRS.contains(r),
            _ => false,
        });
    if compact {
        a.emit_factory_prologue();
    } else {
        a.emit_func_prologue(plan.frame);
    }
    a.subs_imm(FUNC_DEPTH, ARG0, 1);
    a.b_cond(Cond::Le, e.miss);
    a.subs_imm(FUNC_TIMEOUT, ARG1, 1);
    a.b_cond(Cond::Le, e.miss);
    if f.factory {
        // Every child takes exactly one step towards zero. Reject an
        // insufficient budget before allocating any observable object IDs.
        for remaining in [FUNC_DEPTH, FUNC_TIMEOUT] {
            a.cmp(ARG2, remaining);
            a.b_cond(Cond::Ge, e.miss);
        }
    }
    if let Some(ce) = f.receiver {
        guard_object(a, ARG2, Some(ce), e.miss);
    }
    e.block(&g.entry, Some(BlockId(0)));
    for (i, b) in g.blocks.iter().enumerate() {
        e.a.bind(e.labels[i]);
        #[cfg(feature = "jit-profile")]
        e.a.region("body", f.starts.get(i).copied());
        e.block(b, Some(BlockId(i + 1)));
    }
    debug_assert!(e.exits.is_empty());
    let mut a = e.a;
    a.bind(e.miss);
    #[cfg(feature = "jit-profile")]
    a.region("slow", None);
    a.mov_imm64(RET0, 1);
    a.mov_imm64(RET1, 0);
    a.bind(e.done);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    if compact {
        a.emit_factory_epilogue();
    } else {
        a.emit_func_epilogue(plan.frame);
    }
    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let (ptr, _size) = emit_code(a.finish()?)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, f.tier, _func, _oa);
    Some(ptr)
}

fn class_id(a: &mut Assembler, obj: Reg) {
    let abi = ZvalAbi::get();
    a.ldr(FUNC_SCR3, obj, abi.zobj_ce_off);
    a.ldr_w(FUNC_SCR3, FUNC_SCR3, abi.ce_rc_id_off);
}

fn guard_object(a: &mut Assembler, obj: Reg, ce: Option<crate::class::ClassId>, miss: Label) {
    let abi = ZvalAbi::get();
    // At function entry the incoming ABI words are still live. Inside
    // a block only the shared scratch bank is free on both targets.
    let (tmp, mask) = if obj == X {
        (Y, Z)
    } else {
        (FUNC_SCR3, FUNC_SCR4)
    };
    if let Some(ce) = ce {
        a.ldr(tmp, obj, abi.zobj_ce_off);
        a.ldr_w(tmp, tmp, abi.ce_rc_id_off);
        a.cmp_u32(tmp, ce, mask);
        a.b_cond(Cond::Ne, miss);
    }
    let blocked =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    a.ldr_w(tmp, obj, abi.zobj_flags_off);
    a.mov_imm64(mask, blocked.into());
    a.tst_w(tmp, mask);
    a.b_cond(Cond::Ne, miss);
    a.ldr_w(tmp, obj, abi.zobj_props_borrow_off);
    a.cbnz_w(tmp, miss);
}

// X holds a guarded receiver. Produce the address of its declared property.
fn property(a: &mut Assembler, slot: u32, miss: Label) {
    let abi = ZvalAbi::get();
    a.ldr_w(Y, X, abi.zobj_props_len_off);
    a.cmp_u32(Y, slot, Z);
    a.b_cond(Cond::Ls, miss);
    a.add_imm(X, X, abi.zobj_props_tail_off as u16);
    a.slot_addr(X, X, slot);
    a.ldrb(Y, X, 0);
    for tag in [abi.tag_undef, abi.tag_ref] {
        a.cmp_w_imm(Y, tag.into());
        a.b_cond(Cond::Eq, miss);
    }
}

fn unbox(a: &mut Assembler, tag: u8, miss: Label) {
    a.ldrb(Y, X, 0);
    a.cmp_w_imm(Y, tag.into());
    a.b_cond(Cond::Ne, miss);
    a.ldr(X, X, 8);
}

impl Emitter<'_> {
    pub(super) fn function_instruction(&mut self, id: ValueId, slow: Option<Label>) {
        let a = &mut self.a;
        let abi = ZvalAbi::get();
        let loc = &self.plan.loc;
        let dst = loc[id.0];
        let miss = slow.unwrap_or(self.miss);
        match self.g.values[id.0].kind {
            Kind::FuncArg(i) => write(a, dst, ARGS[i as usize]),
            Kind::CallSelf(args, cleanup) => {
                a.mov(ARG0, FUNC_DEPTH);
                a.mov(ARG1, FUNC_TIMEOUT);
                for (reg, arg) in ARGS.into_iter().zip(args) {
                    if let Some(v) = arg {
                        read(a, reg, loc[v.0]);
                    }
                }
                a.bl(self.entry);
                if let Some(parent) = cleanup {
                    let ok = a.label();
                    a.cbz(RET0, ok);
                    read(a, ARG0, loc[parent.0]);
                    a.call_abs(CALL_TMP, abi::jit_drop_raw_obj as *const () as usize);
                    a.b(miss);
                    a.bind(ok);
                } else {
                    a.cbnz(RET0, miss);
                }
                write(a, dst, RET1);
            }
            Kind::NewPair(ce) => {
                a.mov_imm64(ARG0, ce as u64);
                a.mov_imm64(ARG1, 0);
                a.mov_imm64(ARG2, 0);
                a.call_abs(CALL_TMP, abi::jit_new_obj_two_opt as *const () as usize);
                write(a, dst, RET0);
            }
            Kind::InitChild(parent, child, slot) => {
                // The private parent has exactly two null-initialized slots.
                // It owns the moved child even if the next call fails.
                read(a, X, loc[parent.0]);
                a.add_imm(X, X, (abi.zobj_rc_delta + abi.zobj_props_tail_off) as u16);
                a.mov_imm64(Y, abi.tag_obj.into());
                read(a, Z, loc[child.0]);
                a.stp_slot(Y, Z, X, slot, FUNC_SCR3);
            }
            Kind::PackedObject(data, len, index, ce) => {
                read(a, Y, loc[index.0]);
                read(a, Z, loc[len.0]);
                a.cmp(Y, Z);
                a.b_cond(Cond::Hs, miss);
                read(a, X, loc[data.0]);
                a.add_lsl(X, X, Y, 4);
                unbox(a, abi.slot_tag_obj, miss);
                a.add_imm(X, X, abi.zobj_rc_delta as u16);
                guard_object(a, X, Some(ce), miss);
                write(a, dst, X);
            }
            Kind::ObjectSlot(obj, slot) => {
                read(a, X, loc[obj.0]);
                property(a, slot, miss);
                write(a, dst, X);
            }
            Kind::SlotLong(slot) => {
                read(a, X, loc[slot.0]);
                unbox(a, abi.tag_long, miss);
                write(a, dst, X);
            }
            Kind::SlotNull(slot) => {
                read(a, X, loc[slot.0]);
                a.ldrb(X, X, 0);
                a.cmp_w_imm(X, abi.tag_null.into());
                a.cset(X, Cond::Eq);
                write(a, dst, X);
            }
            Kind::CallMethod(slot, site) => {
                read(a, X, loc[slot.0]);
                unbox(a, abi.tag_obj, miss);
                a.add_imm(X, X, abi.zobj_rc_delta as u16);
                guard_object(a, X, None, miss);
                class_id(a, X);
                let done = a.label();
                for &(ce, target) in &self.g.function.as_ref().unwrap().pics[site] {
                    let next = a.label();
                    a.cmp_u32(FUNC_SCR3, ce, FUNC_SCR5);
                    a.b_cond(Cond::Ne, next);
                    match target {
                        Target::Constant(n) => a.mov_imm64(X, n as u64),
                        Target::Property(slot) => {
                            property(a, slot, miss);
                            unbox(a, abi.tag_long, miss);
                        }
                        Target::Recursive | Target::Direct(_) => {
                            a.mov(ARG2, X);
                            a.mov(ARG0, FUNC_DEPTH);
                            a.mov(ARG1, FUNC_TIMEOUT);
                            if let Target::Direct(entry) = target {
                                a.call_abs(CALL_TMP, entry as usize);
                            } else {
                                a.bl(self.entry);
                            }
                            a.cbnz(RET0, miss);
                            a.mov(X, RET1);
                        }
                    }
                    a.b(done);
                    a.bind(next);
                }
                a.b(miss);
                a.bind(done);
                write(a, dst, X);
            }
            _ => unreachable!(),
        }
    }
}
