//! Delayed variance obligation resolution (`zend_inheritance.c`).

use std::rc::Rc;

use crate::class::{ClassEntry, class_by_id};
use crate::func::FuncRef;
use crate::zval::ZStr;

use super::Vm;
use super::errors::E;

/// A signature check held back because a class it names was not loaded
/// (`variance_obligation`, zend_inheritance.c:3110).
pub enum VarianceObligation {
    Compatibility {
        child: FuncRef,
        child_scope: Option<u32>,
        parent: FuncRef,
        parent_scope: Option<u32>,
    },
    /// Parent/interface is still nearly-linked; finish it before us
    /// (`OBLIGATION_DEPENDENCY`).
    Dependency { dependency: crate::class::ClassId },
    /// A set hook's value parameter could not be compared because a class it
    /// names was not loaded (`OBLIGATION_PROPERTY_HOOK`).
    HookVariance {
        prop_ty: crate::types::TypeDecl,
        param_ty: crate::types::TypeDecl,
        class_name: ZStr,
        prop: ZStr,
        param_name: ZStr,
    },
}

/// `CG(delayed_variance_obligations)` bookkeeping lives on the Vm; these are
/// the free functions that resolve it after the delayed autoloads ran.
impl Vm<'_> {
    /// `load_delayed_classes` + `resolve_delayed_variance_obligations`.
    pub(crate) fn finish_delayed_variance(&mut self, ce: &Rc<ClassEntry>) -> bool {
        // `load_delayed_classes`: every name a signature check could not
        // resolve is autoloaded now (each one once -- an absent class stays
        // absent, and the held check reports it).
        while let Some(name) = self.delayed_autoloads.first().cloned() {
            self.delayed_autoloads.remove(0);
            if self.exception.is_some() || self.bailout {
                return false;
            }
            self.find_class(&name);
            if self.exception.is_some() {
                // `zend_exception_uncaught_error("During inheritance of %s, while autoloading %s")`
                self.exception_uncaught_error(&format!(
                    "During inheritance of {}, while autoloading {}",
                    ce.name.c_str(),
                    name.c_str()
                ));
                return false;
            }
            // A nested DECLARE_CLASS may have resolved our obligations via an
            // OBLIGATION_DEPENDENCY and already emitted a variance fatal.
            if self.bailout {
                return false;
            }
        }
        if self.bailout {
            return false;
        }
        if self.unresolved_variance.contains(&ce.id) {
            self.resolve_delayed_variance_obligations(ce)
        } else {
            true
        }
    }

    /// `resolve_delayed_variance_obligations`: re-run the held checks, which
    /// emit their own error when a class is still missing.
    fn resolve_delayed_variance_obligations(&mut self, ce: &Rc<ClassEntry>) -> bool {
        let Some(obligations) = self.delayed_obligations.remove(&ce.id) else {
            self.unresolved_variance.remove(&ce.id);
            return true;
        };
        let mut ok = true;
        for ob in obligations {
            match ob {
                VarianceObligation::Dependency { dependency } => {
                    // Finish the nearly-linked parent/interface first so its
                    // variance fatal fires inside our DECLARE_CLASS, before
                    // any trailing `var_dump(new Self)` in the autoloader.
                    if self.unresolved_variance.contains(&dependency) {
                        let dep = class_by_id(dependency);
                        if !self.resolve_delayed_variance_obligations(&dep) {
                            ok = false;
                            if self.exception.is_some() || self.bailout {
                                return false;
                            }
                        }
                    }
                }
                VarianceObligation::HookVariance {
                    prop_ty,
                    param_ty,
                    class_name,
                    prop,
                    param_name,
                } => {
                    if crate::builtins::signature::covariant_check(
                        self,
                        &prop_ty,
                        Some(ce.id),
                        &param_ty,
                        Some(ce.id),
                    ) != crate::builtins::signature::Compat::Ok
                    {
                        self.error_at(
                            E::COMPILE_ERROR,
                            &format!(
                                "Type of parameter ${} of hook {}::${}::set must be compatible with property type",
                                param_name.c_str(),
                                class_name.c_str(),
                                prop.c_str()
                            ),
                            ce.filename.clone().unwrap_or_default(),
                            ce.line_start,
                        );
                        ok = false;
                        if self.exception.is_some() || self.bailout {
                            return false;
                        }
                    }
                }
                VarianceObligation::Compatibility {
                    child,
                    child_scope,
                    parent,
                    parent_scope,
                } => {
                    if !self.check_deferred_compatibility(
                        &child,
                        child_scope,
                        &parent,
                        parent_scope,
                        ce,
                    ) {
                        ok = false;
                        if self.exception.is_some() || self.bailout {
                            return false;
                        }
                    }
                }
            }
        }
        self.unresolved_variance.remove(&ce.id);
        ok
    }

    /// `check_unrecoverable_load_failure`: a class that variance already
    /// depended on cannot be removed from the table and re-thrown as a
    /// catchable exception (`zend_inheritance.c`).
    pub(super) fn check_unrecoverable_load_failure(
        &mut self,
        id: crate::class::ClassId,
        name: &ZStr,
    ) {
        if !self.unlinked_uses.remove(&id) {
            return;
        }
        if self.exception.is_none() {
            return;
        }
        self.exception_uncaught_error(&format!(
            "During inheritance of {} with variance dependencies",
            name.c_str()
        ));
    }

    fn check_deferred_compatibility(
        &mut self,
        child: &FuncRef,
        child_scope: Option<u32>,
        parent: &FuncRef,
        parent_scope: Option<u32>,
        ce: &Rc<ClassEntry>,
    ) -> bool {
        use crate::builtins::signature::Compat;
        let status = crate::builtins::signature::compatible_scoped(
            self,
            child,
            child_scope,
            parent,
            parent_scope,
        );
        if status == Compat::Ok {
            return true;
        }
        let child_proto = crate::builtins::signature::declaration_for_scope(child, child_scope);
        let parent_proto = crate::builtins::signature::declaration_for_scope(parent, parent_scope);
        let line = child.line_start;
        let file = child
            .op_array()
            .map(|o| o.filename.clone())
            .unwrap_or_else(|| ce.filename.clone().unwrap_or_default());
        if status == Compat::Unresolved {
            // `emit_incompatible_method_error`: a still-pending autoload name
            // yields "Could not check ... because class X is not available".
            // When every delayed name was already tried and the check is still
            // unresolved (cycles / unlinked_instanceof giving up), Zend reports
            // a plain incompatibility instead (`infinite_recursion.phpt`).
            let missing = self
                .delayed_autoloads
                .first()
                .map(|n| n.c_str())
                .unwrap_or_default();
            let msg = if missing.is_empty() {
                format!("Declaration of {child_proto} must be compatible with {parent_proto}")
            } else {
                format!(
                    "Could not check compatibility between {child_proto} and {parent_proto}, because class {missing} is not available"
                )
            };
            self.error_at(E::COMPILE_ERROR, &msg, file, line);
            return false;
        }
        if status == Compat::Warning {
            let silent = child
                .attrs
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(b"ReturnTypeWillChange"));
            if !silent {
                self.error_at(
                    E::DEPRECATED,
                    &format!(
                        "Return type of {child_proto} should either be compatible with {parent_proto}, or the #[\\ReturnTypeWillChange] attribute should be used to temporarily suppress the notice"
                    ),
                    file,
                    line,
                );
            }
            return true;
        }
        self.error_at(
            E::COMPILE_ERROR,
            &format!("Declaration of {child_proto} must be compatible with {parent_proto}"),
            file,
            line,
        );
        false
    }
}
