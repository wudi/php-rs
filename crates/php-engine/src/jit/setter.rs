//! Inline one-argument methods and backed property setters. A plan describes
//! one successful path. Misses retain both the receiver and the original SEND
//! or OP_DATA, including when the setter would coerce or throw.

use crate::array::ArrayHandle;
use crate::class::{ClassEntry, ClassId, PropInfo};
use crate::func::{FuncRef, acc};
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{LeafPlan, METHOD_NAME_LOWERCASE, OpArray, Opcode, Operand, fetch_class};
use crate::types::{TypeDecl, mask};
use crate::vm::{
    Vm, calls::accepts_plain_object, execute::can_release_slot, typecheck::plain_type_mask_pub,
};
use crate::zval::Zval;

pub(super) struct Setter {
    pub(super) receiver: Option<u32>,
    pub(super) value: Operand,
    pub(super) result: Option<u32>,
    pub(super) fluent: bool,
    pub(super) next: usize,
    pub(super) plan: StorePlan,
}

pub(super) struct StorePlan {
    class: ClassId,
    slot: usize,
    frame_slots: usize,
    plain_mask: u32,
    accepted_class: std::cell::Cell<ClassId>,
    object_checks: Box<[TypeDecl]>,
    hook: bool,
    condition: Option<(usize, bool)>,
    release_receiver: bool,
}

impl Setter {
    pub(super) fn analyze(
        oa: &OpArray,
        ip: usize,
        scope: Option<ClassId>,
        targets: &[bool],
        frameless: bool,
    ) -> Option<Self> {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::InitMethodCall if op.ext & !METHOD_NAME_LOWERCASE != 0 => {
                let [send, call, ..] = &oa.ops[ip + 1..] else {
                    return None;
                };
                if call.code != Opcode::DoFcall
                    || !matches!(
                        send.code,
                        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    )
                    || !send.op2.is_unused()
                    || send.ext & crate::compile::expr::SEND_ARGS != 1
                    || !matches!(
                        send.op1,
                        Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)
                    )
                    || targets[ip + 1..=ip + 2].contains(&true)
                {
                    return None;
                }
                let receiver = match op.op1 {
                    Operand::Unused => None,
                    Operand::Cv(cv) => Some(cv),
                    _ => return None,
                };
                let result = match call.result {
                    Operand::Unused => None,
                    Operand::Tmp(_) if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 => None,
                    Operand::Tmp(dst) => Some(dst),
                    _ => return None,
                };
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let (id, index) = oa.method_cache.get_named(site)?;
                if oa.method_cache.get_scoped(site, id, scope) != Some(index) {
                    return None;
                }
                crate::class::query_class_by_id(id, |ce| {
                    let (_, func) = ce.methods.get_index(index)?;
                    let body = func.op_array()?;
                    let LeafPlan::SetThisProp { return_this, .. } = body.leaf_plan() else {
                        return None;
                    };
                    let Operand::Const(ci) = body.ops[1].op2 else {
                        return None;
                    };
                    let Zval::Str(name) = &body.literals[ci as usize] else {
                        return None;
                    };
                    let info = ce.props.get(name)?;
                    if info.has_hooks()
                        || func.hook.is_some()
                        || func.ret_type.as_ref().is_some_and(|ty| {
                            if return_this {
                                ty.mask & (mask::STATIC | mask::OBJECT | mask::MIXED) == 0
                                    && !crate::vm::calls::accepts_plain_object(ty, ce, None)
                            } else {
                                !ty.is_void() && !ty.allows_null() && !ty.is_mixed()
                            }
                        })
                    {
                        return None;
                    }
                    let mut plan = StorePlan::new(ce, info, func)?;
                    plan.release_receiver = receiver.is_some() || (return_this && result.is_none());
                    Some(Self {
                        receiver,
                        value: send.op1,
                        result,
                        fluent: return_this,
                        next: ip + 3,
                        plan,
                    })
                })?
            }
            // Only a real caller lets us inspect the current hook stack.
            Opcode::AssignObj
                if !frameless
                    && op.op1.is_unused()
                    && op.ext == 0
                    && op.jmp != 0
                    && op.result.is_unused() =>
            {
                let data = oa.ops.get(ip + 1)?;
                if data.code != Opcode::OpData
                    || targets[ip + 1]
                    || !matches!(
                        data.op1,
                        Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)
                    )
                {
                    return None;
                }
                let id = scope?;
                let (slot, accepted) = oa.property_cache.get_write(op.jmp, id, scope)?;
                if accepted.mask != 0 || accepted.classes.is_some() {
                    return None;
                }
                crate::class::query_class_by_id(id, |ce| {
                    let info = ce.slots.get(slot)?;
                    let setter = info.hooks[1].as_ref()?;
                    let mut plan = StorePlan::new(ce, info, setter)?;
                    plan.condition = backing_path(ce, info, setter)?;
                    Some(Self {
                        receiver: None,
                        value: data.op1,
                        result: None,
                        fluent: false,
                        next: ip + 2,
                        plan,
                    })
                })?
            }
            _ => None,
        }
    }
}

impl StorePlan {
    fn new(ce: &ClassEntry, info: &PropInfo, func: &FuncRef) -> Option<Self> {
        let body = func.op_array()?;
        let [param] = &*func.params else { return None };
        if ce.has_internal_handlers
            || info.ce != ce.id
            || func.scope != Some(ce.id)
            || info.is_static()
            || info.is_virtual()
            || info.is_readonly()
            || info.flags & acc::DEPRECATED != 0
            || func.flags
                & (acc::STATIC
                    | acc::CTOR
                    | acc::ABSTRACT
                    | acc::DEPRECATED
                    | acc::NODISCARD
                    | acc::RETURN_REFERENCE)
                != 0
            || func.is_closure()
            || param.by_ref
            || param.variadic
            || body.is_generator
            || !body.try_catch.is_empty()
            || !body.auto_globals.is_empty()
            || body.ops.first()?.result != Operand::Cv(0)
        {
            return None;
        }
        let hook = func.hook.is_some();
        // A value must pass both declarations without coercion. Resolve
        // builtin types once. Class and callable checks need the live object.
        let declarations = [param.ty.as_ref(), info.ty.as_ref()]
            .into_iter()
            .flatten()
            .filter(|ty| !ty.is_mixed());
        let plain_mask = declarations
            .clone()
            .fold(mask::ANY, |bits, ty| bits & ty.mask);
        // Keep the common plan small. Only named types and callable need
        // declarations at run time. A scalar-only constraint rules out objects.
        let mut object_checks = Vec::new();
        for ty in declarations.filter(|ty| ty.mask & mask::OBJECT == 0) {
            if ty.classes.is_empty() && ty.mask & mask::CALLABLE == 0 {
                object_checks.clear();
                break;
            }
            if object_checks.first() != Some(ty) {
                object_checks.push(ty.clone());
            }
        }
        Some(Self {
            class: ce.id,
            slot: info.slot as usize,
            frame_slots: body.num_slots as usize,
            plain_mask,
            accepted_class: std::cell::Cell::new(0),
            object_checks: object_checks.into_boxed_slice(),
            hook,
            condition: None,
            release_receiver: hook,
        })
    }

    #[inline]
    fn accepts(&self, value: &Zval) -> bool {
        if !value.is_undef() && self.plain_mask & plain_type_mask_pub(value) != 0 {
            return true;
        }
        let Zval::Obj(obj) = value else {
            return false;
        };
        if self.object_checks.is_empty() {
            return false;
        }
        let ce = obj.ce();
        (ce.id != 0 && self.accepted_class.get() == ce.id) || self.accepts_uncached(ce)
    }

    #[cold]
    #[inline(never)]
    fn accepts_uncached(&self, ce: &ClassEntry) -> bool {
        // Cache only the intersection. A parameter hit alone says nothing
        // about a narrower property declaration.
        let accepted = self
            .object_checks
            .iter()
            .all(|ty| accepts_plain_object(ty, ce, None));
        if accepted {
            self.accepted_class.set(ce.id);
        }
        accepted
    }

    // Ordinary setter methods never need to inspect the hook stack or
    // borrow a static property. Keep both checks off their store path.
    #[inline(never)]
    fn hook_allowed(&self, vm: &Vm<'_>, receiver: &ZObject) -> bool {
        let frames = &vm.frames;
        let recent = &frames[frames.len().saturating_sub(8)..];
        if recent.iter().rev().any(|f| f.func.hook.is_some()) {
            return false;
        }
        self.condition.is_none_or(|(slot, expected)| {
            matches!(receiver.ce.statics[slot].try_borrow().as_deref(), Ok(Zval::Bool(b)) if *b == expected)
        })
    }
}

/// Follow a straight backing write, or a forward branch that skips the
/// entire side path. Read only a plain boolean from a lexical static cell.
fn backing_path(
    ce: &ClassEntry,
    info: &PropInfo,
    setter: &FuncRef,
) -> Option<Option<(usize, bool)>> {
    let body = setter.op_array()?;
    let ops = &body.ops;
    if !matches!(&setter.hook, Some((name, true)) if name == &info.name)
        || !setter.ret_type.as_ref().is_some_and(TypeDecl::is_void)
        || ops.first()?.code != Opcode::Recv
    {
        return None;
    }
    let (at, guard) = if ops.get(1)?.code == Opcode::FetchStaticPropR {
        let read = &ops[1];
        let Operand::Const(index) = read.op2 else {
            return None;
        };
        let Zval::Str(name) = &body.literals[index as usize] else {
            return None;
        };
        let prop = ce.props.get(name)?;
        if !read.op1.is_unused()
            || read.ext != fetch_class::SELF
            || !matches!(read.result, Operand::Tmp(_))
            || !ce.statics_ready.get()
            || !prop.is_static()
            || prop.ce != ce.id
            || prop.flags & acc::DEPRECATED != 0
        {
            return None;
        }
        let invert = ops.get(2)?.code == Opcode::BoolNot;
        if invert && (ops[2].op1 != read.result || !matches!(ops[2].result, Operand::Tmp(_))) {
            return None;
        }
        let pos = 2 + usize::from(invert);
        let branch = ops.get(pos)?;
        if !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            || branch.op1 != ops[pos - 1].result
            || branch.jmp as usize <= pos
        {
            return None;
        }
        (
            branch.jmp as usize,
            Some((prop.slot as usize, (branch.code == Opcode::JmpNz) ^ invert)),
        )
    } else {
        (1, None)
    };
    let [write, data, ret, ..] = ops.get(at..)? else {
        return None;
    };
    let Operand::Const(index) = write.op2 else {
        return None;
    };
    (write.code == Opcode::AssignObj
        && write.op1.is_unused()
        && write.ext == 0
        && write.result.is_unused()
        && matches!(&body.literals[index as usize], Zval::Str(name) if name == &info.name)
        && data.code == Opcode::OpData
        && data.op1 == Operand::Cv(0)
        && ret.code == Opcode::Return
        && (ret.op1.is_unused()
            || matches!(ret.op1, Operand::Const(i) if body.literals[i as usize].is_null())))
    .then_some(guard)
}

// Keep the full retain and release dispatch out of scalar and string stores.
// Copy the complete string handle even when two views share their buffer.
#[inline(always)]
fn store_slot(old: &mut Zval, value: &Zval) -> bool {
    use crate::vm::execute::slot_is_safe_overwrite;
    if slot_is_safe_overwrite(old) && slot_is_safe_overwrite(value) {
        super::abi::overwrite_scalar_slot(old, value.clone());
        true
    } else {
        store_owned_slot(old, value)
    }
}

// Check the displaced owner before cloning the source. Retaining an alias
// must not make a final release appear safe.
#[cold]
#[inline(never)]
fn store_owned_slot(old: &mut Zval, value: &Zval) -> bool {
    use crate::kernel::vec::clone_slot;
    match (old, value) {
        (Zval::Arr(dst), Zval::Arr(src)) => {
            if !ArrayHandle::ptr_eq(dst, src) {
                if ArrayHandle::strong_count(dst) == 1 {
                    return false;
                }
                *dst = src.clone();
            }
        }
        (Zval::Obj(dst), Zval::Obj(src)) => {
            if !dst.is_buffered_and_shared() {
                return false;
            }
            if !ZObj::ptr_eq(dst, src) {
                std::mem::replace(dst, src.clone()).drop_borrow();
            }
        }
        (dst, _) if can_release_slot(dst) => {
            super::abi::release_guarded_slot(std::mem::replace(dst, clone_slot(value)));
        }
        _ => return false,
    }
    true
}

/// # Safety
/// The receiver must be backed by a live ZObj owner for the entire call,
/// including when recording its address in the collector's root buffer.
pub(super) unsafe extern "C" fn jit_store(
    vm: &Vm<'_>,
    receiver: &ZObject,
    value: &Zval,
    plan: &StorePlan,
) -> usize {
    if receiver.ce.id != plan.class
        || receiver.flags.get() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        || receiver.slot_flag(plan.slot) != 0
        || !plan.accepts(value)
        || super::abi::jit_can_inline_leaf(vm, plan.frame_slots) == 0
        || vm.const_expr_loc.is_some()
        || (plan.hook && !plan.hook_allowed(vm, receiver))
    {
        return 0;
    }
    let Ok(mut props) = receiver.props.try_borrow_mut() else {
        return 0;
    };
    let Some(old) = props.get_mut(plan.slot) else {
        return 0;
    };
    if !store_slot(old, value) {
        return 0;
    }
    drop(props);
    // The omitted parameter and explicit receiver would each release a
    // non-final owner. Preserve their order in the collector's root buffer.
    if let Zval::Obj(obj) = value
        && obj.gc_idx.get() == 0
        && obj.flags() & oflags::FREE_CALLED == 0
    {
        obj.note_possible_root();
    }
    if plan.release_receiver
        && receiver.gc_idx.get() == 0
        && receiver.flags.get() & oflags::FREE_CALLED == 0
    {
        // SAFETY: the caller retains its CV or implicit receiver through the store.
        unsafe { super::abi::jit_note_obj_possible_root(receiver) };
    }
    #[cfg(test)]
    TEST_STORES.set(TEST_STORES.get() + 1);
    1
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_STORES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, expected: &str) -> usize {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let before = TEST_STORES.get();
        vm.capture_output();
        assert_eq!(vm.run_direct(src), 0);
        assert_eq!(String::from_utf8(vm.take_output()).unwrap(), expected);
        TEST_STORES.get() - before
    }

    #[test]
    fn scalar_overwrites_copy_string_views_and_release_exactly_one_owner() {
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared bytes");
        let mut slot = Zval::Long(1);
        assert!(store_slot(&mut slot, &Zval::Str(text.clone())));
        assert_eq!(text.rc_count(), 2);
        let view = Zval::Str(ZStr::interned(text.rc()));
        assert!(store_slot(&mut slot, &view));
        assert!(matches!(&slot, Zval::Str(s) if ZStr::ptr_eq(s, &text) && s.is_interned()));
        assert_eq!(text.rc_count(), 3);
        assert!(store_slot(&mut slot, &Zval::Bool(false)));
        assert_eq!(text.rc_count(), 2);
        assert!(matches!(slot, Zval::Bool(false)));
        assert!(store_slot(&mut slot, &Zval::Str(ZStr::one_byte(0xff))));
        assert!(store_slot(&mut slot, &Zval::Double(-0.0)));
        assert!(matches!(slot, Zval::Double(x) if x.is_sign_negative()));
    }

    #[test]
    fn displaced_owners_require_sharing_and_object_buffering() {
        use crate::object::Extra;

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(vm.run_direct("class Item {}"), 0);
        let class = vm.classes[b"item".as_slice()].clone();
        let first = ZObj::new(class.clone(), vec![], Extra::None);
        let second = ZObj::new(class, vec![], Extra::None);
        let mut slot = Zval::Obj(first.clone());
        let value = Zval::Obj(second.clone());
        assert!(!store_slot(&mut slot, &value));
        assert_eq!((first.refcount(), second.refcount()), (2, 2));
        first.note_possible_root();
        let root = first.gc_idx.get();
        assert_ne!(root, 0);
        assert!(store_slot(&mut slot, &value));
        assert_eq!((first.refcount(), second.refcount()), (1, 3));
        assert_eq!((first.gc_idx.get(), second.gc_idx.get()), (root, 0));
        second.note_possible_root();
        drop(value);
        drop(second);
        assert!(!store_slot(&mut slot, &Zval::Null));
        assert!(matches!(&slot, Zval::Obj(o) if o.refcount() == 1));

        let mut array = Zval::new_arr();
        assert!(!store_slot(&mut array, &Zval::new_arr()));
        let other = array.clone();
        assert!(store_slot(&mut array, &other));
        assert!(store_slot(&mut array, &Zval::Long(7)));
        assert!(matches!(&other, Zval::Arr(a) if ArrayHandle::strong_count(a) == 1));
    }

    #[test]
    fn guarded_store_leaves_misses_intact_and_buffers_owners_in_order() {
        use crate::object::{Extra, SLOT_UNSET};
        use crate::vm::Frame;

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct("class Holder { public $item; function put($v) { $this->item = $v; } }"),
            0
        );
        let class = vm.classes[b"holder".as_slice()].clone();
        let func = class.methods[b"put".as_slice()].clone();
        let mut plan = StorePlan::new(&class, &class.slots[0], &func).unwrap();
        plan.release_receiver = true;
        vm.frames
            .push(Frame::new(func.clone(), func.op_array().cloned()));
        let receiver = ZObj::new(class.clone(), vec![Zval::Undef], Extra::None);
        let child = ZObj::new(class, vec![Zval::Null], Extra::None);
        let value = Zval::Obj(child.clone());
        // SAFETY: receiver owns the object throughout every call.
        let store = |value: &Zval| unsafe { jit_store(&vm, &receiver, value, &plan) };
        receiver.set_slot_flag(0, SLOT_UNSET);
        assert_eq!(store(&value), 0);
        receiver.clear_slot_flag(0, SLOT_UNSET);
        let props = receiver.props.borrow();
        assert_eq!(store(&value), 0);
        assert!(props[0].is_undef());
        drop(props);
        assert_eq!(store(&Zval::Undef), 0);
        assert_eq!(store(&Zval::Ref(crate::zval::ZRef::new(Zval::Long(1)))), 0);
        assert_eq!((child.gc_idx.get(), receiver.gc_idx.get()), (0, 0));
        assert_eq!(store(&value), 1);
        assert_ne!(child.gc_idx.get(), 0);
        assert!(child.gc_idx.get() < receiver.gc_idx.get());
        assert_eq!(store(&value), 1);
        assert_eq!(child.refcount(), 3);
        assert_eq!(store(&Zval::new_arr()), 1);
        assert_eq!(child.refcount(), 2);
        assert_eq!(store(&Zval::Null), 0);
        assert!(matches!(receiver.props.borrow()[0], Zval::Arr(_)));
    }

    #[test]
    fn fluent_stores_preserve_scalars_strings_and_shared_arrays() {
        let stores = run(
            r#"
            class Boxed {
                public $any;
                public ?string $text = null;
                public array $items = [];
                public bool $flag = false;
                function put($v) { $this->any = $v; return $this; }
                function text(?string $v) { $this->text = $v; }
                function items(array $v) { $this->items = $v; }
                function flag(bool $v) { $this->flag = $v; }
            }
            function write($o, $n, $s, $a) {
                $same = $o->put($n);
                $o->text($s);
                $o->items($a);
                $o->flag(true);
                return $same;
            }
            $o = new Boxed;
            $a = [1]; $b = [2];
            for ($i = 0; $i < 180; ++$i)
                $same = write($o, $i, (string)$i, ($i & 2) ? $b : $a);
            echo (int)($same === $o), '/', $o->any, '/', $o->text, '/', (int)$o->flag, '/';
            $o->items[0] = 3;
            echo $a[0], $b[0], $o->items[0], '/';
            write($o, 'changed', null, $a);
            echo $o->any, '/', (int)is_null($o->text);
            "#,
            "1/179/179/1/123/changed/1",
        );
        assert!(stores > 400, "{stores}");
    }

    #[test]
    fn coercion_and_typed_references_use_the_original_assignment() {
        for (mode, expected) in [
            ("", "12/34/error"),
            ("declare(strict_types=1);", "strict/34/error"),
        ] {
            let src = r#"
                class Boxed {
                    public int $number = 0;
                    function put(int $v) { $this->number = $v; }
                }
                function write($o, $v) { $o->put($v); }
                $o = new Boxed;
                for ($i = 0; $i < 180; ++$i) write($o, $i);
                try { write($o, '12'); echo $o->number; }
                catch (TypeError $e) { echo 'strict'; }
                $alias =& $o->number;
                write($o, 34);
                echo '/', $alias;
                try { $alias = []; } catch (TypeError $e) { echo '/error'; }
            "#;
            assert!(run(&format!("{mode}{src}"), expected) > 100);
        }
    }

    #[test]
    fn readonly_hooks_and_asymmetric_visibility_keep_access_checks() {
        let stores = run(
            r#"
            class Boxed {
                public readonly int $once;
                public private(set) int $n = 0;
                public int $hooked { set { $this->hooked = $value + 1; } }
                function init($v) { $this->once = $v; }
                function put($v) { $this->n = $v; }
                function hook($v) { $this->hooked = $v; }
            }
            function write($o, $v) {
                $o->put($v);
                $o->hook($v);
                try { $o->init($v); } catch (Error $e) { return 1; }
                return 0;
            }
            $o = new Boxed; $errors = 0;
            for ($i = 0; $i < 180; ++$i) $errors += write($o, $i);
            try { $o->n = 9; } catch (Error $e) { echo 'private/'; }
            echo $o->once, '/', $o->n, '/', $o->hooked, '/', $errors;
            "#,
            "private/0/179/180/179",
        );
        assert!(stores > 100, "{stores}");
    }

    #[test]
    fn displaced_owners_and_narrow_property_types() {
        let stores = run(
            r#"
            class Base {}
            class Child extends Base {
                function __destruct() { echo 'drop/'; }
            }
            class Boxed {
                public Child $item;
                function put(Base $v) { $this->item = $v; }
            }
            function write($o, $v) { $o->put($v); }
            $o = new Boxed; $a = new Child; $b = new Child;
            for ($i = 0; $i < 180; ++$i) write($o, ($i & 2) ? $a : $b);
            try { write($o, new Base); } catch (TypeError $e) { echo 'type/'; }
            write($o, new Child);
            echo 'before/';
            write($o, $a);
            echo 'after/';
            unset($o, $a, $b);
            "#,
            "type/before/drop/after/drop/drop/",
        );
        assert!(stores > 100, "{stores}");
    }
}
