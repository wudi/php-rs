//! Prove a single return path for an array and an optional int|string key.
//! Only the selected path must be pure. All other inputs keep the native call.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, ClassId, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2,
    MJ_SCR3, MJ_SCR4, MJ_SLOTS, MJ_TIMEOUT, OutsideMask, RET0, VirtualArg, VirtualUserCall, Zval,
    ZvalAbi, emit_guard_scalar_slot, emit_operand_ptr, emit_store_bool_const, leaf,
};
use crate::func::{FastBuiltin, FuncRef, acc};
use crate::jit::abi::query;
use crate::opcode::{LeafPlan, OpArrayRef, Opcode, Operand, adjacent_call_end};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::Ty;

#[derive(Clone, Copy)]
pub(super) enum ArrayPredicate {
    Accepts { array: u32 },
    Contains { array: u32, key: u32 },
}

// A namespace fallback is usable only after this request resolved the call.
fn builtin(vm: &Vm<'_>, oa: &OpArrayRef, ip: usize, arity: usize) -> Option<FastBuiltin> {
    let func = oa.cached_function(ip)?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
        || !func.accepts_positional_values(arity)
    {
        return None;
    }
    func.fast_builtin()
}

impl ArrayPredicate {
    // The caller has already checked frameless eligibility and exact positional sends.
    pub(super) fn analyze(
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &OpArrayRef,
        args: &[VirtualArg],
    ) -> Option<Self> {
        if func.hook.is_some()
            || func.params.len() != args.len()
            || !oa.try_catch.is_empty()
            || func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(Ty::True) || !ty.accepts_scalar(Ty::False))
        {
            return None;
        }
        let [VirtualArg::Op(Operand::Cv(array)), rest @ ..] = args else {
            return None;
        };
        if func.params[0]
            .ty
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(Ty::Array))
        {
            return None;
        }
        match rest {
            [] => {
                match oa.leaf_plan() {
                    LeafPlan::TypePredicate { mask: mask::ARRAY }
                    | LeafPlan::ArrayPredicate {
                        namespace_fallback: false,
                    } => {}
                    LeafPlan::ArrayPredicate {
                        namespace_fallback: true,
                    } if builtin(vm, oa, 1, 1)? == FastBuiltin::IsArray => {}
                    _ => return None,
                }
                Some(Self::Accepts { array: *array })
            }
            [VirtualArg::Op(Operand::Cv(key))]
                if func.params[1].ty.as_ref().is_none_or(|ty| {
                    ty.accepts_scalar(Ty::Long) && ty.accepts_scalar(Ty::String)
                }) =>
            {
                if !matches!(oa.leaf_plan(), LeafPlan::ArrayKeyPredicate) {
                    prove_key_query(vm, oa)?;
                }
                Some(Self::Contains {
                    array: *array,
                    key: *key,
                })
            }
            _ => None,
        }
    }

    pub(super) fn emit(
        self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        dst: u32,
        slow: Label,
        done: Label,
        read: Option<super::guarded_read::GuardedRead>,
    ) {
        // Until all tags match, preserve the stack header, old and new SP
        // in SCR0, SCR1 and SCR3 for the ordinary frameless call.
        let call = a.label();
        let array = match self {
            Self::Accepts { array } | Self::Contains { array, .. } => array,
        };
        a.ldrb_slot(MJ_SCR2, MJ_SLOTS, array, MJ_SCR4);
        a.cmp_w_imm(MJ_SCR2, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, call);
        a.cmp_imm(MJ_TIMEOUT, 1);
        a.b_cond(Cond::Ls, call);
        match self {
            Self::Accepts { .. } => emit_store_bool_const(a, abi, MJ_SLOTS, dst, true),
            Self::Contains { key, .. } => {
                a.ldrb_slot(MJ_SCR2, MJ_SLOTS, key, MJ_SCR4);
                let keys = ((1u32 << abi.str_tag_limit) - 1) | (1u32 << abi.tag_long);
                a.branch_tag(MJ_SCR2, keys, MJ_SCR4, OutsideMask(call));
                if let Some(read) = read {
                    read.emit(a, abi, slow);
                    a.bind(call);
                    return;
                }
                a.slot_addr(ARG0, MJ_SLOTS, array);
                a.slot_addr(ARG1, MJ_SLOTS, key);
                a.slot_addr(ARG2, MJ_SLOTS, dst);
                a.call_abs(
                    CALL_TMP,
                    query::dimension::<{ query::EXISTS }> as *const () as usize,
                );
                a.cbz(RET0, slow);
            }
        }
        a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        a.b(done);
        a.bind(call);
    }
}

/// Follow forward branches proved by the two argument tags. Track just the
/// last boolean temporary, rejecting any unproved operation or use of an
/// older result. No writes to parameters or calls into user code are allowed.
fn prove_key_query(vm: &Vm<'_>, oa: &OpArrayRef) -> Option<()> {
    let ops = &oa.ops;
    let array = Operand::Cv(0);
    let key = Operand::Cv(1);
    for (i, arg) in [array, key].into_iter().enumerate() {
        let recv = ops.get(i)?;
        if recv.code != Opcode::Recv || recv.result != arg {
            return None;
        }
    }
    let mut ip = 2;
    let mut known_false = None;
    let result = loop {
        let op = ops.get(ip)?;
        let mut end = ip;
        match op.code {
            Opcode::InstanceOf if op.op1 == array && matches!(op.op2, Operand::Const(_)) => {}
            Opcode::TypeCheck if op.op1 == key && matches!(op.ext, mask::DOUBLE | mask::NULL) => {}
            Opcode::InitNsFcallByName | Opcode::InitFcallByName => {
                end = adjacent_call_end(ops, ip)?;
                let sends = &ops[ip + 1..end];
                match (builtin(vm, oa, ip, sends.len())?, sends) {
                    (FastBuiltin::IsFloat | FastBuiltin::IsDouble | FastBuiltin::IsNull, [a])
                        if a.op1 == key => {}
                    (FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists, [k, a])
                        if k.op1 == key && a.op1 == array =>
                    {
                        break end;
                    }
                    _ => return None,
                }
            }
            Opcode::ArrayKeyExists if op.op1 == key && op.op2 == array => break ip,
            Opcode::Bool | Opcode::JmpNzEx if known_false == Some(op.op1) => {}
            Opcode::JmpZ if known_false == Some(op.op1) && op.jmp as usize > ip => {
                known_false = None;
                ip = op.jmp as usize;
                continue;
            }
            _ => return None,
        }
        if !matches!(ops[end].result, Operand::Tmp(_)) {
            return None;
        }
        known_false = Some(ops[end].result);
        ip = end + 1;
    };
    let mut value = ops[result].result;
    if !matches!(value, Operand::Tmp(_)) {
        return None;
    }
    let mut tail = &ops[result + 1..];
    if let [verify, rest @ ..] = tail
        && verify.code == Opcode::VerifyReturnType
        && verify.op1 == value
        && matches!(verify.result, Operand::Tmp(_))
    {
        value = verify.result;
        tail = rest;
    }
    matches!(tail, [ret, ..] if ret.code == Opcode::Return && ret.op1 == value).then_some(())
}

/// A positional string key probes one plain property. The lookup form also
/// accepts a scalar default or an omitted literal null. Keep the two kinds
/// of membership separate because a present null is observable.
pub(super) struct PropertyQuery {
    class: ClassId,
    slot: u32,
    key: Operand,
    kind: Query,
    dst: u32,
}

enum Query {
    Exists,
    Isset,
    Lookup(Option<Operand>),
}

impl PropertyQuery {
    pub(super) fn analyze(
        class: ClassId,
        func: &FuncRef,
        oa: &OpArrayRef,
        args: &[VirtualArg],
        dst: u32,
    ) -> Option<Self> {
        let [
            VirtualArg::Op(key @ (Operand::Cv(_) | Operand::Const(_))),
            rest @ ..,
        ] = args
        else {
            return None;
        };
        let [param, params @ ..] = func.params.as_slice() else {
            return None;
        };
        if params.len() > 1
            || func.is_variadic()
            || func.flags & acc::CTOR != 0
            || func.hook.is_some()
            || func.is_closure()
            || !oa.try_catch.is_empty()
            || func.params.iter().any(|p| p.by_ref)
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(Ty::String))
            || oa.ops.first()?.code != Opcode::Recv
            || oa.ops[0].result != Operand::Cv(0)
        {
            return None;
        }
        let [prop, test, tail @ ..] = oa.ops.get(func.params.len()..)? else {
            return None;
        };
        if !prop.op1.is_unused()
            || !matches!(prop.op2, Operand::Const(_))
            || !matches!(prop.result, Operand::Tmp(_))
            || !matches!(test.result, Operand::Tmp(_))
        {
            return None;
        }
        let exists = match (prop.code, test.code) {
            (Opcode::FetchObjR, Opcode::ArrayKeyExists)
                if test.op1 == Operand::Cv(0) && test.op2 == prop.result =>
            {
                true
            }
            (Opcode::FetchObjIs, Opcode::IssetIsEmptyDimObj)
                if test.op1 == prop.result && test.op2 == Operand::Cv(0) && test.ext & 1 == 0 =>
            {
                false
            }
            _ => return None,
        };
        let kind = match params {
            [] if rest.is_empty() => {
                leaf::getter_return_verification(tail, test.result)?;
                if func
                    .ret_type
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(Ty::True) || !ty.accepts_scalar(Ty::False))
                {
                    return None;
                }
                if exists { Query::Exists } else { Query::Isset }
            }
            [default]
                if exists
                    && default.ty.as_ref().is_none_or(|ty| ty.is_mixed())
                    && func.ret_type.as_ref().is_none_or(|ty| ty.is_mixed()) =>
            {
                let recv = &oa.ops[1];
                if recv.result != Operand::Cv(1) {
                    return None;
                }
                let fallback = match rest {
                    [] if recv.code == Opcode::RecvInit
                        && recv.ext == 0
                        && matches!(recv.op2, Operand::Const(i) if matches!(oa.literals.get(i as usize), Some(Zval::Null))) =>
                    {
                        None
                    }
                    [VirtualArg::Op(value @ (Operand::Cv(_) | Operand::Const(_)))]
                        if matches!(recv.code, Opcode::Recv | Opcode::RecvInit) =>
                    {
                        Some(*value)
                    }
                    _ => return None,
                };
                // Both arms must feed the very same return, with no other
                // work between the membership test and the second read.
                let [branch, again, read, _, _, missing, ret @ ..] = tail else {
                    return None;
                };
                let read_ip = oa.ops.len() - tail.len() + 2;
                let (result, join) = super::guarded_read::ternary_result(&oa.ops, read_ip)?;
                if branch.code != Opcode::JmpZ
                    || branch.op1 != test.result
                    || branch.jmp as usize != read_ip + 3
                    || join != read_ip + 4
                    || again.code != Opcode::FetchObjR
                    || !again.op1.is_unused()
                    || !super::guarded_read::same_key(&oa.literals, prop.op2, again.op2)
                    || !matches!(again.result, Operand::Tmp(_))
                    || read.code != Opcode::FetchDimR
                    || read.op1 != again.result
                    || read.op2 != test.op1
                    || !matches!(read.result, Operand::Tmp(_))
                    || missing.code != Opcode::QmAssign
                    || missing.op1 != recv.result
                    || missing.result != Operand::Tmp(result)
                {
                    return None;
                }
                leaf::getter_return_verification(ret, missing.result)?;
                Query::Lookup(fallback)
            }
            _ => return None,
        };
        if !super::is_frameless_eligible(func, oa) {
            return None;
        }
        let ce = crate::class::class_by_id(class);
        let slot = leaf::plain_property_slot(&ce, func, oa, prop)?;
        Some(Self {
            class,
            slot: slot as u32,
            key: *key,
            kind,
            dst,
        })
    }

    pub(super) fn emit(
        &self,
        a: &mut Assembler,
        vm: &Vm<'_>,
        call: &VirtualUserCall,
        literals: &[Zval],
        miss: Label,
    ) -> leaf::LeafResult {
        let abi = ZvalAbi::get();
        leaf::emit_leaf_guard(a, vm, call.arms[0].callee_num_slots, miss, None);
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, self.dst, miss);
        leaf::emit_receiver::<false>(a, abi, call.receiver, miss);
        a.cmp_u32(MJ_SCR0, self.class, MJ_SCR3);
        a.b_cond(Cond::Ne, miss);
        leaf::emit_property_base(a, abi, miss);
        a.slot_addr(ARG0, MJ_SCR1, self.slot);
        let helper = match self.kind {
            Query::Exists | Query::Isset => {
                emit_operand_ptr(a, self.key, ARG1);
                if matches!(self.kind, Query::Exists) {
                    property_contains::<false> as *const ()
                } else {
                    property_contains::<true> as *const ()
                }
            }
            Query::Lookup(default) => {
                let default = default.filter(|v| {
                    !matches!(v, Operand::Const(i) if matches!(literals[*i as usize], Zval::Null))
                });
                // The literal pool lives as long as the caller's code. Keep
                // numeric strings on the PHP offset conversion path.
                if let Operand::Const(i) = self.key
                    && let Zval::Str(name) = &literals[i as usize]
                    && crate::array::numeric_key(name.as_bytes()).is_none()
                    && default.is_none_or(|v| match v {
                        Operand::Const(i) => {
                            super::is_inline_literal_copyable(&literals[i as usize])
                        }
                        _ => false,
                    })
                {
                    a.mov_imm64(ARG1, std::ptr::from_ref(name) as u64);
                    if let Some(value) = default {
                        emit_operand_ptr(a, value, ARG3);
                        lookup_literal_or as *const ()
                    } else {
                        lookup_literal as *const ()
                    }
                } else {
                    if let Some(value) = default {
                        emit_operand_ptr(a, value, ARG3);
                    } else {
                        a.mov_imm64(ARG3, 0);
                    }
                    emit_operand_ptr(a, self.key, ARG1);
                    property_lookup as *const ()
                }
            }
        };
        // Key and default are borrowed CVs or constants. The result TMP
        // cannot be the receiver, and every miss leaves it untouched.
        a.slot_addr(ARG2, MJ_SLOTS, self.dst);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, miss);
        leaf::LeafResult::stored(call)
    }
}

#[cfg(test)]
thread_local! {
    static PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LITERALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

extern "C" fn property_contains<const ISSET: bool>(
    property: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let (Zval::Arr(array), Zval::Str(name)) = (property, key) else {
        return 0;
    };
    let found = if ISSET {
        let Some(found) = crate::vm::execute::query_plain_dimension_isset(array, key) else {
            return 0;
        };
        found
    } else {
        array.contains_string_offset(name)
    };
    out.write(Zval::Bool(found));
    #[cfg(test)]
    PROBES.set(PROBES.get() + 1);
    1
}

/// No argument can warn or require a conversion. A present null wins
/// over the default, and referenced elements still return by value.
extern "C" fn lookup_literal(
    property: &Zval,
    name: &crate::zval::ZStr,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    read_literal(property, name, out, || Zval::Null)
}

extern "C" fn lookup_literal_or(
    property: &Zval,
    name: &crate::zval::ZStr,
    out: &mut std::mem::MaybeUninit<Zval>,
    default: &Zval,
) -> usize {
    read_literal(property, name, out, || default.clone())
}

#[inline]
fn read_literal(
    property: &Zval,
    name: &crate::zval::ZStr,
    out: &mut std::mem::MaybeUninit<Zval>,
    missing: impl FnOnce() -> Zval,
) -> usize {
    let Zval::Arr(array) = property else { return 0 };
    // Write through the projection so the probe needs only a hit bit.
    // Zval::deref copies plain slots and retains a counted string once.
    if array
        .query_zstr(name, |value| {
            out.write(value.deref());
        })
        .is_none()
    {
        out.write(missing());
    }
    #[cfg(test)]
    LITERALS.set(LITERALS.get() + 1);
    1
}

extern "C" fn property_lookup(
    property: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    default: Option<&Zval>,
) -> usize {
    let (Zval::Arr(array), Zval::Str(name)) = (property, key) else {
        return 0;
    };
    // Even a hit receives the default. A reference, undefined CV or final
    // object release must still go through the ordinary SEND and return.
    if default.is_some_and(|v| !super::is_inline_literal_copyable(v)) {
        return 0;
    }
    let value = array
        .query_string_offset(name, Zval::deref)
        .unwrap_or_else(|| default.cloned().unwrap_or(Zval::Null));
    out.write(value);
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + 1);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_reads_preserve_null_references_and_numeric_offsets() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = LITERALS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Map {
                public $data = ['name' => null, 1 => 'i', '01' => 's'];
                function read(string $key, mixed $default = null): mixed {
                    return array_key_exists($key, $this->data) ? $this->data[$key] : $default;
                }
            }
            function readMap($m) {
                $a = $m->read('name', 'absent');
                $b = $m->read('01');
                $c = $m->read('1');
                return ($a ?? 'null') . $b . $c;
            }
            $m = new Map;
            for ($i=0; $i<160; ++$i) $v = readMap($m);
            echo $v;
            unset($m->data['name']);
            echo readMap($m);
            $m->data['name'] =& $ref;
            $ref = 'x';
            echo readMap($m);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"nullsiabsentsixsi");
        assert!(LITERALS.get() - before > 200);
    }

    #[test]
    fn method_probes_and_default_reads_share_leaf_guards() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let counts = (PROBES.get(), LOOKUPS.get());
        assert_eq!(
            vm.run_direct(
                r#"
            class Table {
                public $items = ['a'=>null, 7=>'seven'];
                function has(string $k): bool { return array_key_exists($k, $this->items); }
                function present(string $k): bool { return isset($this->items[$k]); }
                function get(string $k, mixed $d = null): mixed {
                    return array_key_exists($k, $this->items) ? $this->items[$k] : $d;
                }
            }
            class ChildTable extends Table {}
            class OverrideTable extends Table {
                function get(string $k, mixed $d = null): mixed { return 'override'; }
            }
            function query($holder, $k) {
                $h = $holder->table->has($k);
                $p = $holder->table->present($k);
                $v = $holder->table->get($k, 'missing');
                return (int)$h . (int)$p . ':' . ($v ?? 'null');
            }
            function getOne($a) { return $a->get('7'); }
            $holder = (object)['table'=>new ChildTable];
            for ($i=0; $i<180; ++$i) {
                $result = query($holder, 'a');
                $one = getOne($holder->table);
            }
            echo $result, ':', $one, ':', query($holder, '07'), ':';
            $holder->table->items[7] =& $ref;
            $ref = 'ref';
            echo query($holder, '7'), ':';
            $holder->table = new OverrideTable;
            echo query($holder, '7');
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"10:null:seven:00:missing:11:ref:11:override"
        );
        assert!(PROBES.get() - counts.0 > 250, "{}", PROBES.get() - counts.0);
        assert!(
            LOOKUPS.get() - counts.1 > 250,
            "{}",
            LOOKUPS.get() - counts.1
        );
    }
}
