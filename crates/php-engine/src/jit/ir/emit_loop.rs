//! OSR guards and effects. Inputs live across a bridge use preserved
//! registers or spills. All recovery arguments are staged before any call.
use super::*;
use crate::opcode::Operand;
use crate::vm::Vm;

extern "C" fn receiver(
    vm: &Vm<'_>,
    fi: usize,
    cv: u32,
    this: u32,
    ce: u32,
    scope: u64,
) -> *const crate::object::ZObject {
    if vm.frames[fi].scope().map(u64::from).unwrap_or(u64::MAX) != scope {
        return std::ptr::null();
    }
    // SAFETY: the frame and receiver index are from the guarded op array.
    unsafe { abi::jit_check_obj_class(vm, fi, cv, this, ce) }
}

extern "C" fn enter_cursor(
    vm: &Vm<'_>,
    fi: usize,
    iter: u32,
    out: &mut std::mem::MaybeUninit<abi::ForeachView>,
    cv: u32,
    scope: u64,
) -> usize {
    if cv != u32::MAX {
        let frame = &vm.frames[fi];
        if frame.scope().map(u64::from).unwrap_or(u64::MAX) != scope {
            return 0;
        }
        // Replacing the value on exit must not drop a last owner. A previous
        // yielded object remains pinned by the active iterator.
        match &frame.slots[cv as usize] {
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Double(_) | Zval::Long(_) => {}
            Zval::Obj(old) => {
                let Some((_, crate::vm::iter::FeIter::Arr { arr, pos })) =
                    frame.cold.as_ref().and_then(|c| c.iters.last())
                else {
                    return 0;
                };
                if *pos == 0
                    || arr.query_int(
                        (*pos - 1) as i64,
                        |z| matches!(z,Zval::Obj(o) if o.as_ptr()==old.as_ptr()),
                    ) != Some(true)
                {
                    return 0;
                }
            }
            _ => return 0,
        }
    }
    // SAFETY: the allocator reserved a full view in the current native frame.
    unsafe { abi::jit_foreach_enter(vm, fi, iter, out.as_mut_ptr()) }
}

impl Emitter<'_> {
    pub(super) fn loop_instruction(&mut self, id: ValueId, slow: Option<Label>) {
        let a = &mut self.a;
        let loc = &self.plan.loc;
        let dst = loc[id.0];
        let area = self.plan.area[id.0];
        let miss = slow.unwrap_or(self.miss);
        match self.g.values[id.0].kind {
            Kind::VerifyClosure(cv, func, capture) => {
                a.ldr(ARG0, SP, VM);
                a.ldr(ARG1, SP, FI);
                a.mov_imm64(ARG2, cv.into());
                a.mov_imm64(ARG3, func as u64);
                if let Some((idx, kind, value)) = capture {
                    // ExpectedCapture is a repr(C) record of three words.
                    const _: () = assert!(std::mem::size_of::<abi::ExpectedCapture>() == 24);
                    for (offset, bits) in [(0, idx as u64), (8, u64::from(kind)), (16, value)] {
                        a.mov_imm64(D, bits);
                        a.str(D, SP, OFFSET + offset);
                    }
                }
                a.add_imm(ARG4, SP, OFFSET as u16);
                a.mov_imm64(ARG5, u64::from(capture.is_some()));
                a.call_abs(CALL_TMP, abi::jit_verify_closure as *const () as usize);
                a.cbz(RET0, miss);
            }
            Kind::Receiver(cv, ce, scope) => {
                a.ldr(ARG0, SP, VM);
                a.ldr(ARG1, SP, FI);
                a.mov_imm64(ARG2, cv.unwrap_or(0).into());
                a.mov_imm64(ARG3, u64::from(cv.is_none()));
                a.mov_imm64(ARG4, ce.into());
                a.mov_imm64(ARG5, scope.map(u64::from).unwrap_or(u64::MAX));
                a.call_abs(CALL_TMP, receiver as *const () as usize);
                a.cbz(RET0, miss);
                write(a, dst, RET0);
            }
            Kind::CursorData(iter, cv, scope) => {
                a.ldr(ARG0, SP, VM);
                a.ldr(ARG1, SP, FI);
                a.mov_imm64(ARG2, iter.into());
                a.add_imm(ARG3, SP, area as u16);
                a.mov_imm64(ARG4, cv.unwrap_or(u32::MAX).into());
                a.mov_imm64(ARG5, scope.map(u64::from).unwrap_or(u64::MAX));
                a.call_abs(CALL_TMP, enter_cursor as *const () as usize);
                a.cbz(RET0, miss);
                a.ldr(A, SP, area);
                write(a, dst, A);
            }
            Kind::CursorPos(data) => {
                a.ldr(A, SP, self.plan.area[data.0] + 16);
                write(a, dst, A);
            }
            Kind::BindRow {
                data,
                len,
                index,
                cv,
                column,
            } => {
                read(a, A, loc[index.0]);
                read(a, B, loc[len.0]);
                a.cmp(A, B);
                a.b_cond(Cond::Hs, miss);
                read(a, B, loc[data.0]);
                a.add_lsl(ARG0, B, A, 4);
                a.slot_addr(ARG1, LOOP_SLOTS, cv);
                if let Some(key) = column {
                    match key {
                        Operand::Const(c) => {
                            a.ldr(ARG2, SP, LITERALS);
                            a.slot_addr(ARG2, ARG2, c);
                        }
                        Operand::Cv(k) => a.slot_addr(ARG2, LOOP_SLOTS, k),
                        _ => unreachable!(),
                    }
                    a.call_abs(CALL_TMP, abi::jit_bind_row_column as *const () as usize);
                    a.cbz(RET0, miss);
                    write(a, dst, RET1);
                } else {
                    a.call_abs(CALL_TMP, abi::jit_bind_packed_row as *const () as usize);
                    a.cbz(RET0, miss);
                    a.str(RET1, SP, area);
                    write(a, dst, RET0);
                }
            }
            Kind::Counter {
                array,
                prefix,
                suffix,
                default,
                delta,
            } => {
                a.slot_addr(ARG0, LOOP_SLOTS, array);
                a.ldr(ARG1, SP, LITERALS);
                a.mov_imm64(ARG2, prefix.into());
                read(a, ARG3, loc[suffix.0]);
                a.mov_imm64(ARG4, default as u64);
                a.mov_imm64(ARG5, delta as u64);
                a.call_abs(
                    CALL_TMP,
                    abi::jit_hashmap_prefix_int_add as *const () as usize,
                );
                a.cbz(RET0, miss);
                write(a, dst, RET0);
            }
            Kind::CheckCounter(status) => {
                read(a, A, loc[status.0]);
                a.cmp_imm(A, 2);
                a.b_cond(Cond::Eq, miss);
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn commit_loop_state(&mut self, slot: Slot, off: u32) {
        let a = &mut self.a;
        match slot {
            Slot::Cursor(iter, cursor) => {
                a.ldr(ARG0, SP, VM);
                a.ldr(ARG1, SP, FI);
                a.mov_imm64(ARG2, iter.into());
                let helper = match cursor {
                    Cursor::Nested(cv) => {
                        a.mov_imm64(ARG3, cv.into());
                        a.ldr(ARG4, SP, off);
                        abi::jit_materialize_foreach_iter as *const ()
                    }
                    Cursor::Active(cv) => {
                        a.ldr(ARG3, SP, off);
                        if let Some(cv) = cv {
                            a.mov_imm64(ARG4, cv.into());
                            abi::jit_foreach_sync_obj as *const ()
                        } else {
                            abi::jit_foreach_sync as *const ()
                        }
                    }
                };
                a.call_abs(CALL_TMP, helper as usize);
            }
            Slot::Prefix(cv, prefix) => {
                let skip = a.label();
                a.ldr(A, SP, off + 8);
                a.cbz(A, skip);
                a.slot_addr(ARG0, LOOP_SLOTS, cv);
                a.ldr(ARG1, SP, LITERALS);
                a.mov_imm64(ARG2, prefix.into());
                a.ldr(ARG3, SP, off);
                a.call_abs(CALL_TMP, abi::jit_concat_prefix_int as *const () as usize);
                a.bind(skip);
            }
            _ => unreachable!(),
        }
    }
}
