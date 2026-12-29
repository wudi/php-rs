//! A method can write the same declaration on many different subclasses.
//! Inheritance shares PropInfoRef in slot order. A redeclaration replaces
//! that entry, even when the slot number and property type stay the same.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Label,
    MJ_VM, Operand, PinnedTables, RET0, ZObject, Zval, acc, emit_operand_ptr,
};
use crate::class::PropInfoRef;
use crate::jit::abi::jit_assign_nested_obj_prop;
use crate::vm::{calls::accepts_plain_value_cached, execute::can_release_slot};
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    static NESTED_HITS: Cell<usize> = const { Cell::new(0) };
    static INHERITED_HITS: Cell<usize> = const { Cell::new(0) };
}

fn declaration(scope: ClassId, literals: &[Zval], name: Operand) -> Option<PropInfoRef> {
    let Operand::Const(i) = name else { return None };
    let Zval::Str(name) = literals.get(i as usize)? else {
        return None;
    };
    crate::class::query_class_by_id(scope, |ce| {
        let info = ce.props.get(name)?;
        // Only the declaring scope has unconditional access to both
        // directions, including private and asymmetric set visibility.
        (info.ce == scope
            && !info.is_static()
            && !info.is_virtual()
            && !info.has_hooks()
            && info.flags & acc::DEPRECATED == 0)
            .then(|| info.clone())
    })?
}

#[inline]
fn live_slot(object: &ZObject, info: &PropInfoRef) -> Option<usize> {
    let slot = info.slot as usize;
    (!object.ce.has_internal_property_handlers
        && object.flags.get() & BLOCKED_OBJ_FLAGS == 0
        && PropInfoRef::ptr_eq(object.ce.slots.get(slot)?, info)
        && object.slot_flag(slot) == 0)
        .then_some(slot)
}

struct Write {
    target: PropInfoRef,
    accepted: Cell<ClassId>,
}

impl Write {
    fn new(scope: ClassId, literals: &[Zval], name: Operand) -> Option<Self> {
        let target = declaration(scope, literals, name)?;
        (!target.is_readonly()).then_some(Self {
            target,
            accepted: Cell::new(0),
        })
    }

    #[inline]
    fn store(&self, object: &ZObject, value: &Zval) -> Option<()> {
        let slot = live_slot(object, &self.target)?;
        if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
            || self
                .target
                .ty
                .as_ref()
                .is_some_and(|ty| !accepts_plain_value_cached(ty, value, Some(&self.accepted)))
        {
            return None;
        }
        let mut props = object.props.try_borrow_mut().ok()?;
        let dst = props.get_mut(slot)?;
        if !can_release_slot(dst) {
            return None;
        }
        *dst = value.clone();
        Some(())
    }
}

extern "C" fn assign(plan: &Write, receiver: &Zval, value: &Zval) -> usize {
    let Zval::Obj(object) = receiver else {
        return 0;
    };
    let hit = plan.store(object, value).is_some();
    #[cfg(test)]
    if hit {
        INHERITED_HITS.set(INHERITED_HITS.get() + 1);
    }
    usize::from(hit)
}

struct Nested {
    outer: PropInfoRef,
    write: Write,
}

impl Nested {
    fn store(&self, base: &ZObject, value: &Zval) -> Option<()> {
        let index = live_slot(base, &self.outer)?;
        // Hold the outer borrow until commit. A self-link fails the inner
        // mutable borrow and resumes with both objects untouched.
        let props = base.props.try_borrow().ok()?;
        let Zval::Obj(inner) = props.get(index)? else {
            return None;
        };
        self.write.store(inner, value)
    }
}

unsafe extern "C" fn assign_nested<const PLANNED: bool>(
    vm: &mut super::Vm<'_>,
    base: &ZObject,
    first: &Zval,
    second: &Zval,
    value: &Zval,
    scope_or_plan: usize,
) -> usize {
    if !PLANNED {
        return jit_assign_nested_obj_prop(vm, base, first, second, value, scope_or_plan);
    }
    // SAFETY: the compiled site pins the plan for its entire lifetime.
    let plan = unsafe { &*(scope_or_plan as *const Nested) };
    if plan.store(base, value).is_some() {
        #[cfg(test)]
        NESTED_HITS.set(NESTED_HITS.get() + 1);
        return 1;
    }
    jit_assign_nested_obj_prop(vm, base, first, second, value, plan.outer.ce as usize + 1)
}

/// Reuse the fixed declaration after an exact-class miss. Temporary
/// operands still use the ordinary ownership-transferring helper.
pub(super) fn emit_inherited(
    a: &mut Assembler,
    tables: &mut PinnedTables,
    scope: Option<ClassId>,
    literals: &[Zval],
    op: &super::Op,
    rhs: Operand,
    done: Label,
) {
    if let Some(scope) = scope
        && matches!(op.op1, Operand::Cv(_))
        && matches!(rhs, Operand::Cv(_) | Operand::Const(_))
        && let Some(plan) = Write::new(scope, literals, op.op2)
    {
        a.mov_imm64(ARG0, tables.pin(plan) as u64);
        emit_operand_ptr(a, op.op1, ARG1);
        emit_operand_ptr(a, rhs, ARG2);
        a.call_abs(CALL_TMP, assign as *const () as usize);
        a.cbnz(RET0, done);
    }
}

/// ARG1 holds the checked outer object. A layout miss can still use the
/// scope-aware lookup for unrelated classes and redeclared properties.
pub(super) fn emit_nested(
    a: &mut Assembler,
    tables: &mut PinnedTables,
    scope: Option<ClassId>,
    literals: &[Zval],
    [outer, target, rhs]: [Operand; 3],
) {
    a.mov(ARG0, MJ_VM);
    emit_operand_ptr(a, outer, ARG2);
    emit_operand_ptr(a, target, ARG3);
    emit_operand_ptr(a, rhs, ARG4);
    if let Some(id) = scope
        && let Some(outer) = declaration(id, literals, outer)
        && let Some(write) = Write::new(id, literals, target)
    {
        a.mov_imm64(ARG5, tables.pin(Nested { outer, write }) as u64);
        a.call_abs(CALL_TMP, assign_nested::<true> as *const () as usize);
    } else {
        a.mov_imm64(ARG5, scope.map_or(0, |id| id as u64 + 1));
        a.call_abs(CALL_TMP, assign_nested::<false> as *const () as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_writes_use_shared_declarations_and_deopt_on_replacement() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let nested = NESTED_HITS.get();
        let inherited = INHERITED_HITS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Link {
                public ?Link $next = null;
                public int $n = 0;
                function direct($other, $n) { $other->n = $n; }
                function nested($other, $n) { $other->next->n = $n; }
            }
            class A extends Link {}
            class B extends Link {}
            class Adjusted extends Link {
                public int $n { set { echo 'hook:'; $this->n = $value + 7; } }
            }
            $x = new A;
            $y = new B;
            $x->next = $y;
            $y->next = $x;
            for ($i = 0; $i < 200; $i++) {
                $z = ($i & 1) ? $x : $y;
                $x->direct($z, $i);
                $x->nested($z, $i + 1);
            }
            echo $x->n, ':', $y->n, ':';
            $x->next = new Adjusted;
            $x->nested($x, 4);
            echo $x->next->n, ':';
            $x->next = $y;
            $alias = &$y->n;
            $x->nested($x, 91);
            echo $alias;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"199:200:hook:11:91");
        assert!(NESTED_HITS.get() - nested > 100);
        assert!(INHERITED_HITS.get() - inherited > 40);
    }
}
