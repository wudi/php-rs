//! Plan list destructuring for native packed reads and framed foreach fetches.

use super::{
    ARG0, Assembler, CALL_TMP, ClassId, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR5, MJ_SLOTS,
    MJ_THIS, MJ_THIS_PROPS, Op, OpArray, Opcode, Operand, OutsideMask, RET0, RET1, Reg, Vm, Zval,
    ZvalAbi, emit_guard_obj_slot_writable, emit_guard_scalar_slot, emit_retain_plain,
    plain_tag_mask, resolve_this_prop_write,
};
use crate::jit::abi;

/// A run of by-value list assignments from the same temporary. Keep the
/// source alive through the normal final FREE, including on a partial list.
pub(super) struct PackedList {
    source: u32,
    writes: Vec<ListWrite>,
    owner: Option<ClassId>,
    pub(super) end: usize,
}

struct ListWrite {
    index: u32,
    tmp: u32,
    base: Reg,
    dst: u32,
    tags: u32,
}

impl PackedList {
    pub(super) fn analyze(
        vm: &Vm<'_>,
        oa: &OpArray,
        scope: Option<ClassId>,
        abi: &ZvalAbi,
        ip: usize,
    ) -> Option<Self> {
        let Operand::Tmp(source) = oa.ops[ip].op1 else {
            return None;
        };
        let mut end = ip;
        let mut writes: Vec<ListWrite> = Vec::new();
        let mut owner = None;
        // Bound native code size. Longer lists can start another run.
        while writes.len() < 16 {
            let [read, assign, rest @ ..] = &oa.ops[end..] else {
                break;
            };
            let (Operand::Const(key), Operand::Tmp(tmp)) = (read.op2, read.result) else {
                break;
            };
            if read.code != Opcode::FetchListR
                || read.ext != 0
                || read.op1 != Operand::Tmp(source)
                || tmp == source
                || !assign.result.is_unused()
            {
                break;
            }
            let Zval::Long(index @ 0..=4094) = oa.literals[key as usize] else {
                break;
            };
            let (base, dst, tags, width) = match assign.code {
                Opcode::Assign
                    if assign.op2 == read.result
                        && let Operand::Cv(dst) = assign.op1 =>
                {
                    (MJ_SLOTS, dst, plain_tag_mask(abi), 2)
                }
                Opcode::AssignObj
                    if assign.op1.is_unused()
                        && assign.ext == 0
                        && let [data, free, ..] = rest
                        && data.code == Opcode::OpData
                        && data.op1 == read.result
                        && free.code == Opcode::Free
                        && free.op1 == read.result
                        && let Some(sid) = scope
                        && let Some((slot, tags, None)) = resolve_this_prop_write(
                            vm,
                            oa,
                            abi,
                            scope,
                            None,
                            0,
                            assign.op2,
                            &oa.literals,
                            false,
                        ) =>
                {
                    // No coercion, class resolution or property hooks during commit.
                    owner = Some(sid);
                    (MJ_THIS_PROPS, slot as u32, tags & plain_tag_mask(abi), 4)
                }
                _ => break,
            };
            if tags == 0 || writes.iter().any(|w| w.base == base && w.dst == dst) {
                break;
            }
            writes.push(ListWrite {
                index: index as u32,
                tmp,
                base,
                dst,
                tags,
            });
            end += width;
        }
        (writes.len() >= 2 && end < oa.ops.len()).then_some(Self {
            source,
            writes,
            owner,
            end,
        })
    }

    /// A framed fetch can also commit a whole projection into distinct locals.
    pub(super) fn fetch_plan(&self, op: &Op, targets: &[bool]) -> Option<abi::FetchList> {
        if op.op2 != Operand::Tmp(self.source)
            || self.owner.is_some()
            || self.writes.len() > abi::FetchList::LIMIT
            || targets.contains(&true)
        {
            return None;
        }
        let fetch = abi::FirstFetch::new(op)?;
        let columns = self
            .writes
            .iter()
            .map(|w| (w.index, w.tmp, w.dst))
            .collect();
        Some(abi::FetchList { fetch, columns })
    }

    pub(super) fn emit(&self, a: &mut Assembler, abi: &ZvalAbi, done: Label) {
        let miss = a.label();
        if let Some(owner) = self.owner {
            a.cbz(MJ_THIS_PROPS, miss);
            a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            a.cmp_u32(MJ_SCR0, owner, MJ_SCR1);
            a.b_cond(Cond::Ne, miss);
        }
        // Check every destination before taking the packed view. An alias,
        // final release or typed-property failure must see earlier writes
        // performed in order by the original opcodes.
        for w in &self.writes {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, w.tmp, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Ne, miss);
            if w.base == MJ_THIS_PROPS {
                emit_guard_obj_slot_writable(a, abi, MJ_THIS, w.dst as usize, miss);
            }
            emit_guard_scalar_slot(a, abi, w.base, w.dst, miss);
        }
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.source, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, miss);
        a.slot_addr(ARG0, MJ_SLOTS, self.source);
        a.call_abs(CALL_TMP, abi::jit_packed_read_view as *const () as usize);
        let required = self.writes.iter().map(|w| w.index).max().unwrap() + 1;
        a.cmp_imm(RET1, required as u16);
        a.b_cond(Cond::Lo, miss);
        a.mov(MJ_SCR5, RET0);
        for w in &self.writes {
            a.ldrb_slot(MJ_SCR0, MJ_SCR5, w.index, MJ_SCR3);
            // ArraySlot can also encode a hole or a promoted read handle.
            a.cmp_w_imm(MJ_SCR0, 32);
            a.b_cond(Cond::Hs, miss);
            a.branch_tag(MJ_SCR0, w.tags, MJ_SCR1, OutsideMask(miss));
        }
        // Retaining a guarded element preserves the packed view in SCR5.
        for w in &self.writes {
            a.ldp_slot(RET0, RET1, MJ_SCR5, w.index, MJ_SCR3);
            emit_retain_plain(a, abi, w.tags);
            a.stp_slot(RET0, RET1, w.base, w.dst, MJ_SCR3);
        }
        a.b(done);
        a.bind(miss);
    }
}
