//! Instance dispatch for direct calls, nested arguments and inline leaves.
//! A receiver class selects the guard. The lexical scope selects private
//! declarations, which need not occupy the receiver's method table slot.

use super::{
    ClassEntry, ClassId, FuncRef, METHOD_NAME_LOWERCASE, Op, OpArray, Operand, Rc, Zval, acc,
};
use crate::class::class_by_id;
use crate::zval::ZStr;

pub(super) fn method_name(oa: &OpArray, op: &Op) -> Option<ZStr> {
    let Operand::Const(index) = op.op2 else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(index as usize)? else {
        return None;
    };
    Some(if op.ext & METHOD_NAME_LOWERCASE != 0 {
        name.clone()
    } else {
        name.to_ascii_lowercase()
    })
}

/// Only ordinary instance bodies can use the positional native call ABI.
/// Constructor failure, reference returns and observable call diagnostics
/// need the VM's full method dispatch.
pub(super) fn direct_instance(method: &FuncRef) -> bool {
    method.flags
        & (acc::STATIC
            | acc::ABSTRACT
            | acc::DEPRECATED
            | acc::NODISCARD
            | acc::CTOR
            | acc::CLOSURE
            | acc::RETURN_REFERENCE)
        == 0
        && method.hook.is_none()
}

/// Check the lexical target before letting the ABI resolver validate
/// visibility and publish its method-table link. A private ancestor may
/// have a different signature from the receiver's public override.
pub(super) fn accepts_pic_call(
    ce: &ClassEntry,
    name: &ZStr,
    scope: Option<ClassId>,
    nargs: usize,
) -> bool {
    let Some(method) = ce.methods.get(name) else {
        return false;
    };
    let target = scoped_method(ce, name, method, scope);
    direct_instance(&target)
        && nargs >= target.required as usize
        && target.accepts_positional_values(nargs.min(target.num_params()))
}

pub(super) struct InstanceTargets {
    pub(super) cold: bool,
    pub(super) arms: Vec<(Rc<ClassEntry>, FuncRef)>,
}

impl InstanceTargets {
    pub(super) fn resolve(
        oa: &OpArray,
        op: &Op,
        scope: Option<ClassId>,
        this_class: Option<ClassId>,
    ) -> Self {
        let site = op.ext & !METHOD_NAME_LOWERCASE;
        let entries = oa.method_cache.entries_at(site);
        let cold = entries.is_empty();
        let mut arms = Vec::with_capacity(entries.len());
        for (id, index) in entries {
            // entries_at deduplicates by class and discards visibility keys.
            if oa.method_cache.get_scoped(site, id, scope) != Some(index) {
                continue;
            }
            let ce = class_by_id(id);
            if let Some((name, method)) = ce.methods.get_index(index) {
                let target = scoped_method(&ce, name, method, scope);
                arms.push((ce, target));
            }
        }
        // A private ancestor substitution deliberately leaves the VM cache
        // empty. Never publish its target under the child's table index.
        if cold
            && op.op1.is_unused()
            && let Some(id) = this_class.or(scope)
            && let Some(name) = method_name(oa, op)
        {
            let ce = class_by_id(id);
            if !ce.has_internal_handlers
                && let Some(method) = ce.methods.get(&name)
            {
                let target = scoped_method(&ce, &name, method, scope);
                if target.visibility() == acc::PUBLIC
                    || target.scope == scope
                    || (target.visibility() == acc::PROTECTED && scope == Some(id))
                {
                    arms.push((ce, target));
                }
            }
        }
        Self { cold, arms }
    }
}

/// Only a declaration owned by the calling class wins. An inherited
/// private method in an intermediate class's table grants no visibility.
fn scoped_method(
    receiver: &ClassEntry,
    name: &[u8],
    method: &FuncRef,
    scope: Option<ClassId>,
) -> FuncRef {
    if method.scope != scope
        && let Some(id) = scope
    {
        let lexical = class_by_id(id);
        if let Some(private) = lexical.methods.get(name)
            && private.scope == scope
            && private.visibility() == acc::PRIVATE
            && receiver.instance_of(&lexical)
        {
            return private.clone();
        }
    }
    method.clone()
}

#[cfg(test)]
mod tests {
    use super::super::{Opcode, analyze_inlined_leaf_calls, collect_jump_targets};
    use super::*;

    #[test]
    fn cold_and_cached_targets_keep_lexical_private_scope() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            class Root {
                private function item() { return 11; }
                function read() { return $this->ITEM(); }
            }
            class Mid extends Root { public function item() { return 22; } }
            class LastChild extends Mid { public function item() { return 33; } }
            class Other { public function item() { return 44; } }
        "#
            ),
            0
        );
        let root = &vm.classes[b"root".as_slice()];
        let other = &vm.classes[b"other".as_slice()];
        let child = &vm.classes[b"lastchild".as_slice()];
        let oa = root.methods[b"read".as_slice()].op_array().unwrap();
        let (ip, op) = oa
            .ops
            .iter()
            .enumerate()
            .find(|(_, op)| op.code == Opcode::InitMethodCall)
            .unwrap();
        let site = op.ext & !METHOD_NAME_LOWERCASE;
        let scope = Some(root.id);
        let resolve = || InstanceTargets::resolve(oa, op, scope, Some(child.id));
        let cold = resolve();
        assert!(cold.cold);
        assert_eq!(cold.arms[0].0.id, child.id);
        assert!(FuncRef::ptr_eq(
            &cold.arms[0].1,
            &root.methods[b"item".as_slice()]
        ));
        let leaves = analyze_inlined_leaf_calls(
            &vm,
            oa,
            scope,
            Some(child.id),
            &collect_jump_targets(oa),
            &mut Vec::new(),
        );
        assert!(leaves.contains_key(&ip));
        assert!(oa.method_cache.get_named(site).is_none());

        let index = child.methods.get_full(b"item".as_slice()).unwrap().0;
        oa.method_cache
            .insert_scoped(site, child.id, Some(child.id), index);
        assert!(resolve().arms.is_empty());
        oa.method_cache.insert(site, child.id, index);
        assert_eq!(resolve().arms[0].1.scope, scope);
        let index = other.methods.get_full(b"item".as_slice()).unwrap().0;
        oa.method_cache.insert(site, other.id, index);
        assert_eq!(resolve().arms[0].1.scope, Some(other.id));
    }
}
