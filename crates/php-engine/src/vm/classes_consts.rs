//! Class constant, property default, and static property evaluation.

use std::rc::Rc;

use crate::class::{ClassConst, ClassEntry, cflags, class_by_id};
use crate::constexpr::CExpr;
use crate::func::acc;
use crate::zval::{ZStr, Zval};

use super::Vm;
use super::classes::{deprecation_suffix, is_pure_const_cexpr};
use super::errors::E;

impl Vm<'_> {
    // ---- constants / defaults / statics ---------------------------------------------------------

    /// Evaluate all class constants (`zend_update_class_constants` subset).
    pub(crate) fn ensure_class_constants(&mut self, ce: &Rc<ClassEntry>) -> bool {
        if ce.defaults_ready.get() {
            return true;
        }
        // constant ASTs are evaluated before the property default tables, so a
        // failing constant stops the instantiation (zend_API.c:1844)
        if !self.update_class_constants(ce) {
            return false;
        }
        self.init_class_defaults(ce);
        self.exception.is_none()
    }

    pub(crate) fn init_class_defaults(&mut self, ce: &Rc<ClassEntry>) {
        if ce.defaults_ready.get() {
            return;
        }
        if let Some(p) = &ce.parent {
            self.init_class_defaults(p);
            if self.exception.is_some() {
                return;
            }
        }
        let mut defaults = vec![Zval::Undef; ce.slots.len()];
        for (i, info) in ce.slots.iter().enumerate() {
            // inherited slots reuse the parent's evaluated default
            if info.ce != ce.id {
                let owner = class_by_id(info.ce);
                if owner.defaults_ready.get()
                    && let Some(v) = owner.defaults.borrow().get(i)
                {
                    defaults[i] = v.clone();
                    continue;
                }
            }
            // Zend consumes a compiled literal into the default table, so the
            // property info keeps no second reference (`zend_compile_prop_decl`).
            // A constant AST stays in place while it evaluates and is only
            // replaced on success (`update_property`), so a re-entrant
            // instantiation from an autoloader evaluates it again (gh10709_2).
            let is_lit = matches!(&*info.default.borrow(), Some(CExpr::Lit(_)));
            let default = if is_lit && !self.fpm_fast_cache {
                info.default.borrow_mut().take()
            } else {
                info.default.borrow().clone()
            };
            let v = match &default {
                None => {
                    // a backed untyped property defaults to null, even when
                    // hooked (`zend_verify_hooked_property`)
                    if info.ty.is_none() && !info.is_virtual() {
                        Zval::Null
                    } else {
                        Zval::Undef
                    }
                }
                Some(CExpr::Lit(v)) => v.clone(),
                Some(e) => {
                    let scope = class_by_id(info.ce);
                    match self.eval_const_expr(e, Some(&scope), Some(ce)) {
                        Some(v) => {
                            let v = if let Some(t) = &info.ty {
                                let ctx = super::typecheck::TypeCtx {
                                    scope: Some(scope.clone()),
                                    called: None,
                                    strict: true,
                                    internal: None,

                                    declared: None,
                                };
                                match self.verify_type(v, t, &ctx) {
                                    Ok(v) => v,
                                    Err(bad) => {
                                        self.type_error(format!(
                                            "Cannot assign {} to property {}::${} of type {}",
                                            bad.value_name(),
                                            scope.name.c_str(),
                                            info.name.c_str(),
                                            t.to_string_plain()
                                        ));
                                        return;
                                    }
                                }
                            } else {
                                v
                            };
                            if self.fpm_fast_cache
                                && is_pure_const_cexpr(e)
                                && !matches!(v, Zval::Obj(_) | Zval::Resource(_) | Zval::Ref(_))
                            {
                                let _arena = crate::mem::pause();
                                *info.default.borrow_mut() = Some(CExpr::Lit(v.clone()));
                            }
                            v
                        }
                        None => {
                            return;
                        }
                    }
                }
            };
            defaults[i] = v;
        }
        // xsltMaxDepth/xsltMaxVars are library globals, so ext/xsl fills the
        // two XSLTProcessor defaults in when it creates the object.
        #[cfg(feature = "ext-xsl")]
        crate::builtins::xsl::init_class_defaults(ce, &mut defaults);
        *ce.defaults.borrow_mut() = defaults;
        ce.defaults_ready.set(true);
    }

    /// Initialize static property values on first use.
    pub(crate) fn init_statics(&mut self, ce: &Rc<ClassEntry>) -> bool {
        if ce.statics_ready.get() {
            return true;
        }
        if let Some(p) = &ce.parent
            && !self.init_statics(p)
        {
            return false;
        }
        ce.statics_ready.set(true);
        for info in ce.props.values() {
            if !info.is_static() || info.ce != ce.id {
                continue;
            }
            let cell = ce.statics[info.slot as usize].clone();
            if !cell.borrow().is_undef() {
                continue;
            }
            let default_expr = info.default.borrow().clone();
            let v = match &default_expr {
                None => {
                    if info.ty.is_none() {
                        Zval::Null
                    } else {
                        Zval::Undef
                    }
                }
                Some(CExpr::Lit(v)) => v.clone(),
                Some(e) => match self.eval_const_expr(e, Some(ce), Some(ce)) {
                    Some(v) => {
                        if self.fpm_fast_cache
                            && is_pure_const_cexpr(e)
                            && !matches!(v, Zval::Obj(_) | Zval::Resource(_) | Zval::Ref(_))
                        {
                            let _arena = crate::mem::pause();
                            *info.default.borrow_mut() = Some(CExpr::Lit(v.clone()));
                        }
                        v
                    }
                    None => {
                        ce.statics_ready.set(false);
                        return false;
                    }
                },
            };
            *cell.borrow_mut() = v;
        }
        true
    }

    /// `zend_deprecated_class_constant` for a `#[\Deprecated]` constant.
    fn deprecated_class_constant(&mut self, c: &ClassConst, name: &[u8]) {
        if c.attrs.is_empty() {
            return;
        }
        // `zend_deprecated_class_constant` passes c->ce as its scope; the
        // message may read this very constant, so skip a re-entrant report
        let id: ZStr = [c.ce.to_string().as_bytes(), b"::", &c.name]
            .concat()
            .into();
        if self.deprecating.contains(&id) {
            return;
        }
        let ce = class_by_id(c.ce);
        self.deprecating.push(id);
        let since_message = deprecation_suffix(self, &c.attrs, Some(&ce));
        self.deprecating.pop();
        let Some((since, message)) = since_message else {
            return;
        };
        let what = if c.flags & acc::CASE != 0 {
            "Enum case"
        } else {
            "Constant"
        };
        let mut msg = format!(
            "{what} {}::{} is deprecated",
            ce.name.c_str(),
            String::from_utf8_lossy(name)
        );
        if !since.is_empty() {
            msg.push_str(&format!(" since {since}"));
        }
        if !message.is_empty() {
            msg.push_str(&format!(", {message}"));
        }
        // a user class constant reports E_USER_DEPRECATED (zend_execute.c)
        let level = if ce.flags & cflags::INTERNAL != 0 {
            E::DEPRECATED
        } else {
            E::USER_DEPRECATED
        };
        self.error(level, msg);
    }

    /// Class constant fetch with visibility (`zend_get_class_constant_ex`).
    pub(crate) fn class_constant(
        &mut self,
        fi: usize,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        silent: bool,
    ) -> Option<Zval> {
        let scope = self.scope_of(fi);
        self.class_constant_scoped(ce, name, scope.as_ref(), silent)
    }

    pub fn class_constant_scoped(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> Option<Zval> {
        self.class_constant_named(ce, name, scope, silent, &ce.name, false)
    }

    /// The same, with the text an "Undefined constant" error names: a
    /// const-expression fetch reports the class as written, not resolved.
    ///
    /// `mark` is set for `zend_get_class_constant_ex` (const expr, `constant()`,
    /// `defined()`). The VM opcode and `zend_update_class_constants` pass false:
    /// they update a constant without marking it, so a cycle is reported on the
    /// constant the expression fetched, spelled as written.
    pub(crate) fn class_constant_named(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
        shown: &[u8],
        mark: bool,
    ) -> Option<Zval> {
        let Some(c) = ce.consts.get(name).cloned() else {
            let mut m = b"Undefined constant ".to_vec();
            m.extend_from_slice(shown);
            m.extend_from_slice(b"::");
            m.extend_from_slice(name);
            self.throw_error_bytes("Error", &m);
            return None;
        };
        if c.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope.map(|s| s.id) != Some(c.ce) {
            let decl = class_by_id(c.ce);
            let ok = c.flags & acc::PRIVATE == 0 && super::objects::check_protected(&decl, scope);
            if !ok {
                self.plain_error(format!(
                    "Cannot access {} constant {}::{}",
                    super::objects::visibility_str(c.flags),
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
        }
        if ce.flags & cflags::TRAIT != 0 && !silent {
            // `zend_get_constant_ex`: a trait constant has no direct access
            self.throw_error(
                "Error",
                format!(
                    "Cannot access trait constant {}::{} directly",
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ),
            );
            return None;
        }
        // while a constant expression is being evaluated a class-constant
        // read is still reported: `zend_get_constant_ex` calls
        // zend_deprecated_class_constant before resolving the AST, so the
        // message's own reads warn too (GH-18461's silence only applies to
        // evaluating the constant itself)
        if !silent {
            self.deprecated_class_constant(&c, name);
        }
        let pending = c.value.borrow().is_undef() && c.expr.is_some();
        if pending && mark {
            if c.evaluating.get() {
                self.plain_error(format!(
                    "Cannot declare self-referencing constant {}::{}",
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
            c.evaluating.set(true);
        }
        let v = self.const_value(ce, &c);
        if pending && mark {
            c.evaluating.set(false);
        }
        v
    }

    /// `zend_update_class_constants`: evaluate every constant AST of `ce`
    /// (`ce.consts` already contains inherited non-overridden constants).
    pub(crate) fn update_class_constants(&mut self, ce: &Rc<ClassEntry>) -> bool {
        let consts: Vec<Rc<ClassConst>> = ce.consts.values().cloned().collect();
        for c in consts {
            // `Z_TYPE(c->value) == IS_CONSTANT_AST`
            let pending = c.value.borrow().is_undef();
            if c.flags & acc::CASE != 0 || !pending {
                continue;
            }
            if c.expr.is_some() {
                let owner = class_by_id(c.ce);
                if self.const_value(&owner, &c).is_none() {
                    return false;
                }
            }
        }
        true
    }

    /// Evaluate (once) and return a class constant's value.
    pub(crate) fn const_value(&mut self, ce: &Rc<ClassEntry>, c: &Rc<ClassConst>) -> Option<Zval> {
        if c.flags & acc::CASE != 0 {
            let owner = class_by_id(c.ce);
            return crate::builtins::enums::enum_case(self, &owner, &c.name);
        }
        let v = c.value.borrow().clone();
        if !v.is_undef() {
            return Some(v);
        }
        let Some(e) = c.expr.clone() else {
            return Some(Zval::Null);
        };
        let owner = class_by_id(c.ce);
        // `zend_update_class_constant` evaluates the AST without deprecation
        // diagnostics; only later fetches report them (GH-18461). The visited
        // mark lives on the fetch (`class_constant_named`), not here: the VM
        // opcode updates a constant without marking it.
        let saved = std::mem::replace(&mut self.const_eval_silent, true);
        let r = self.eval_const_expr_ex(&e, Some(&owner), Some(ce), true);
        self.const_eval_silent = saved;
        let v = r?;
        if let Some(t) = &c.ty {
            // Typed class constants never coerce (no `__toString` for a
            // `string` constant): `zend_verify_class_constant_type` is strict.
            let ctx = super::typecheck::TypeCtx {
                scope: Some(owner.clone()),
                called: Some(ce.clone()),
                strict: true,
                internal: None,

                declared: None,
            };
            match self.verify_type(v.clone(), t, &ctx) {
                Ok(v2) => {
                    *c.value.borrow_mut() = v2.clone();
                    return Some(v2);
                }
                Err(bad) => {
                    self.type_error(format!(
                        "Cannot assign {} to class constant {}::{} of type {}",
                        bad.value_name(),
                        owner.name.c_str(),
                        c.name.c_str(),
                        t.to_string_plain()
                    ));
                    return None;
                }
            }
        }
        *c.value.borrow_mut() = v.clone();
        Some(v)
    }
}
