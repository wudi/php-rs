//! A cached negative match can finish a positional replacement without
//! building a call. Keep the original INIT and all SENDs on every miss.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR3, MJ_SCR4,
    MJ_SLOTS, MJ_VM, OpArray, Opcode, Operand, RET0, RET1, Vm, Zval, ZvalAbi,
    emit_guard_scalar_slot, emit_operand_ptr, emit_retain_plain,
};
use crate::builtins::pcre;
use crate::func::{BuiltinFn, acc};
use crate::opcode::adjacent_call_end;

pub(super) struct Replacement {
    pattern: Operand,
    callback: Operand,
    subject: Operand,
    count: Option<Operand>,
    dst: u32,
    defined: bool,
    pub(super) next: usize,
}

impl Replacement {
    pub(super) fn analyze(vm: &Vm<'_>, oa: &OpArray, ip: usize, targets: &[bool]) -> Option<Self> {
        let init = &oa.ops[ip];
        if !matches!(
            init.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) || !(4..=7).contains(&init.jmp)
        {
            return None;
        }
        let func = oa.cached_function(ip)?;
        if !std::ptr::fn_addr_eq(
            func.builtin_handler()?,
            pcre::preg_replace_callback as BuiltinFn,
        ) || !vm.bundled_function_semantics(&func)
            || func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        {
            return None;
        }
        let end = adjacent_call_end(&oa.ops, ip)?;
        let call = &oa.ops[end];
        let Operand::Tmp(dst) = call.result else {
            return None;
        };
        if end != ip + init.jmp as usize
            || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
            || targets[ip + 1..=end].contains(&true)
        {
            return None;
        }
        let sends = &oa.ops[ip + 1..end];
        // Let ZPP handle coercion and errors. The limit and flags do not
        // affect a confirmed miss, but must already be ordinary integers.
        for send in [sends.get(3), sends.get(5)].into_iter().flatten() {
            if !matches!(send.op1, Operand::Const(i) if matches!(oa.literals[i as usize], Zval::Long(_)))
            {
                return None;
            }
        }
        let count = match sends.get(4) {
            Some(send) if send.code == Opcode::SendVarEx && matches!(send.op1, Operand::Cv(_)) => {
                Some(send.op1)
            }
            Some(_) => return None,
            None => None,
        };
        let defined = super::call_result::defined_target(&oa.ops, &oa.literals, end);
        Some(Self {
            pattern: sends[0].op1,
            callback: sends[1].op1,
            subject: sends[2].op1,
            count,
            dst,
            defined: defined.is_some(),
            next: defined.unwrap_or(end + 1),
        })
    }

    pub(super) fn emit(self, a: &mut Assembler, abi: &ZvalAbi, done: Label) {
        let ordinary = a.label();
        if self.defined {
            // The strict null test consumes the result. Leave its slot empty.
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.dst, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Ne, ordinary);
        } else {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, self.dst, ordinary);
        }
        a.mov(ARG0, MJ_VM);
        emit_operand_ptr(a, self.pattern, ARG1);
        emit_operand_ptr(a, self.callback, ARG2);
        emit_operand_ptr(a, self.subject, ARG3);
        if let Some(count) = self.count {
            emit_operand_ptr(a, count, ARG4);
        } else {
            a.mov_imm64(ARG4, 0);
        }
        a.call_abs(CALL_TMP, replacement_miss as *const () as usize);
        a.cbz(RET0, ordinary);
        if !self.defined {
            // A hit proves the subject is a direct string. The optional
            // count lives behind a reference and cannot alias this slot.
            emit_operand_ptr(a, self.subject, MJ_SCR3);
            a.ldp_slot(RET0, RET1, MJ_SCR3, 0, MJ_SCR4);
            emit_retain_plain(a, abi, 0xffff);
            a.stp_slot(RET0, RET1, MJ_SLOTS, self.dst, MJ_SCR3);
        }
        a.b(done);
        a.bind(ordinary);
    }
}

// Match the VM's replacement_without_callback eligibility. In particular,
// a first by-reference SEND must still create its reference, and callable
// resolution must not be responsible for rooting a new closure.
extern "C" fn replacement_miss(
    vm: &Vm<'_>,
    pattern: &Zval,
    callback: &Zval,
    subject: &Zval,
    count: Option<&Zval>,
) -> usize {
    let (Zval::Str(pattern), Zval::Obj(callback), Zval::Str(subject)) =
        (pattern, callback, subject)
    else {
        return 0;
    };
    if !vm.can_enter_direct_call()
        || !vm.can_omit_prefix_frame()
        || callback.gc_idx.get() == 0
        || !matches!(&*callback.extra.borrow(), crate::object::Extra::Closure(c) if !c.fake && c.this.is_none())
    {
        return 0;
    }
    let count = match count {
        Some(Zval::Ref(r))
            if !r.has_sources() && crate::vm::execute::slot_is_safe_overwrite(&r.borrow()) =>
        {
            Some(r)
        }
        Some(_) => return 0,
        None => None,
    };
    if !pcre::replacement_misses(vm, pattern, subject) || crate::mem::overflow_pending() {
        return 0;
    }
    if let Some(count) = count {
        count.set(Zval::Long(0));
    }
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    1
}

#[cfg(test)]
thread_local! {
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn negative_matches_preserve_count_aliases_and_reenter_for_callbacks() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = HITS.get();
    assert_eq!(
        vm.run_direct(
            r#"
        function transform($cb, $pattern, $subject, &$count) {
            return preg_replace_callback($pattern, $cb, $subject, -1, $count, PREG_OFFSET_CAPTURE);
        }
        $calls = 0;
        $cb = static function ($m) use (&$calls) { ++$calls; return "yy"; };
        $count = 1;
        $alias =& $count;
        $sum = 0;
        for ($i = 0; $i < 160; ++$i) {
            $subject = $i % 4 ? "ab" : "ax";
            $result = transform($cb, "/x/", $subject, $count);
            $sum += $alias + strlen($result);
        }
        echo $sum, ":", $count, ":", $calls;
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"400:0:40");
    assert!(HITS.get() > before);
}
