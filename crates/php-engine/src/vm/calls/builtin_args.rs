//! Check builtin arity, fill defaults and coerce arguments in the live frame.

use std::rc::Rc;

use crate::args::Arguments;
use crate::array::{Key, ZArray};
use crate::func::{Func, FuncBody, FuncRef, acc};
use crate::vm::{self, Vm};
use crate::zval::Zval;

impl Vm<'_> {
    /// `Z_PARAM_VARIADIC_WITH_NAMED`: these builtins forward unknown names.
    fn consumes_extra_named(func: &Func) -> bool {
        let n = func.name.as_bytes();
        if func.scope.is_none() && n.eq_ignore_ascii_case(b"call_user_func") {
            return true;
        }
        let Some(scope) = func.scope else {
            return false;
        };
        let ce = crate::class::class_by_id(scope);
        let lc = ce.lcname.as_bytes();
        (lc == b"closure"
            && (n.eq_ignore_ascii_case(b"call") || n.eq_ignore_ascii_case(b"__invoke")))
            || (lc == b"reflectionfunction" && n.eq_ignore_ascii_case(b"invoke"))
            || (lc == b"reflectionmethod" && n.eq_ignore_ascii_case(b"invoke"))
            || (lc == b"reflectionclass" && n.eq_ignore_ascii_case(b"newinstance"))
    }

    #[inline(always)]
    pub(crate) fn bundled_function_semantics(&self, func: &Func) -> bool {
        if matches!(func.body, FuncBody::Native(_)) {
            return false;
        }
        if func.scope.is_none() {
            return !self.extensions.is_custom_function(func.name.as_bytes());
        }
        if !self.extensions.has_custom_classes() {
            return true;
        }
        if func.trait_scope.is_some()
            && func.declaration_origin().is_some_and(|(scope, _)| {
                self.extensions
                    .class_definition(crate::class::class_by_id(scope).lcname.as_bytes())
                    .is_some()
            })
        {
            return false;
        }
        match func.scope {
            Some(scope) => self
                .extensions
                .class_definition(crate::class::class_by_id(scope).lcname.as_bytes())
                .is_none(),
            None => !self.extensions.is_custom_function(func.name.as_bytes()),
        }
    }

    /// Fold only registered integers. The request table takes precedence,
    /// but only entries from the immutable startup table can be reused.
    fn builtin_flags(&self, expr: &crate::constexpr::CExpr, stable: &mut bool) -> Option<i64> {
        use crate::constexpr::CExpr;
        match expr {
            CExpr::Binary(php_ast::BinOp::BitOr, left, right, _) => {
                Some(self.builtin_flags(left, stable)? | self.builtin_flags(right, stable)?)
            }
            CExpr::Lit(Zval::Long(value)) => Some(*value),
            CExpr::Const { name, .. } => {
                let key = name.strip_prefix(b"\\").unwrap_or(name);
                let entry = if let Some(local) = self.constants.get(key) {
                    *stable = false;
                    local
                } else if let Some(builtin) = self.builtin_constants.map.get(key) {
                    builtin
                } else {
                    // A namespace may need canonicalization. Keep this rare
                    // case on the ordinary lookup path.
                    *stable = false;
                    self.find_constant_entry(name)?
                };
                let Zval::Long(value) = entry.value else {
                    return None;
                };
                Some(value)
            }
            _ => None,
        }
    }

    /// The declaration owns the expression. A weak owner distinguishes
    /// reused addresses and forces a fresh identity on FuncRef::make_mut.
    /// Keep no PHP values or function bodies alive between requests.
    fn builtin_integer_default(
        &self,
        func: &FuncRef,
        index: usize,
        expr: &crate::constexpr::CExpr,
    ) -> Option<i64> {
        struct Entry {
            request: u64,
            constants: std::rc::Weak<vm::BuiltinConstants>,
            local_count: usize,
            func: crate::func::WeakFuncRef,
            index: usize,
            value: i64,
        }
        const SLOTS: usize = 16;
        thread_local! {
            static DEFAULTS: std::cell::RefCell<[Option<Entry>; SLOTS]> =
                const { std::cell::RefCell::new([const { None }; SLOTS]) };
        }
        let slot = ((func.as_ptr() as usize >> 4) ^ index) % SLOTS;
        DEFAULTS.with_borrow_mut(|entries| {
            if let Some(hit) = &entries[slot]
                && hit.request == self.request_identity
                && hit.index == index
                && hit.local_count == self.constants.len()
                && hit.constants.as_ptr() == Rc::as_ptr(&self.builtin_constants)
                && hit
                    .func
                    .upgrade()
                    .is_some_and(|f| FuncRef::ptr_eq(&f, func))
            {
                return Some(hit.value);
            }

            // define_constant_ex rejects shadowing startup entries. Recheck
            // after preload inserts request constants. Custom registries
            // install directly into the request table and never qualify.
            let mut stable = true;
            let value = self.builtin_flags(expr, &mut stable)?;
            if stable {
                entries[slot] = Some(Entry {
                    request: self.request_identity,
                    constants: Rc::downgrade(&self.builtin_constants),
                    local_count: self.constants.len(),
                    func: func.downgrade(),
                    index,
                    value,
                });
            }
            Some(value)
        })
    }

    /// Internal defaults suppress constant deprecations. Leave lazy
    /// registration and missing names to the evaluator outside cache borrows.
    pub(super) fn builtin_default(&mut self, func: &FuncRef, index: usize) -> Option<Zval> {
        use crate::constexpr::CExpr;
        let default = func.params[index].default.as_ref()?;
        match default {
            CExpr::Lit(value) => Some(value.clone()),
            CExpr::Array(items, _) if items.is_empty() => Some(Zval::new_arr()),
            CExpr::Const { .. } | CExpr::Binary(php_ast::BinOp::BitOr, ..)
                if self.exception.is_none()
                    && let Some(value) = self.builtin_integer_default(func, index, default) =>
            {
                Some(Zval::Long(value))
            }
            CExpr::Const { name, .. } if let Some(entry) = self.find_constant_entry(name) => {
                Some(entry.value.clone())
            }
            _ => {
                let saved = std::mem::replace(&mut self.const_eval_silent, true);
                let value = self.eval_const_expr(default, None, None);
                self.const_eval_silent = saved;
                value
            }
        }
    }

    /// ZPP for builtins: argument count, named-arg defaults, type coercion.
    /// Coerces the args of frame `idx` in place (no per-call clone).
    pub(super) fn prepare_builtin_args(
        &mut self,
        func: &FuncRef,
        idx: usize,
        named: Option<&ZArray>,
        strict: bool,
        bundled: bool,
    ) -> bool {
        let nparams = func.num_params();
        let variadic = func.is_variadic();
        let required = func.required as usize;
        // The frame records the supplied count before any defaults are appended.
        let n = self.frames[idx].num_args as usize;
        // formatted lazily: only the error paths below need it
        let fname = || vm::errors::func_display_name(func);
        // a builtin that runs its own ZPP (ReflectionMethod::invoke*)
        let own_zpp = bundled && crate::builtins::zpp_skipped(func);
        #[cfg(all(unix, feature = "ext-ev"))]
        let own_zpp = own_zpp || (!bundled && crate::builtins::ev::uses_native_parameters(func));
        // An `UNKNOWN` parameter default leaves arity validation to the
        // native handler's parameter parser.
        let (min_args, max_args) = if bundled {
            crate::builtins::zpp_arity(func, n).unwrap_or((required, nparams))
        } else {
            #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
            {
                crate::builtins::redis_zpp_arity(self, func).unwrap_or((required, nparams))
            }
            #[cfg(not(all(not(target_os = "wasi"), feature = "ext-redis")))]
            {
                (required, nparams)
            }
        };
        if func.flags & acc::USER_ARG_INFO == 0
            && !own_zpp
            && (n < min_args || (!variadic && n > max_args))
        {
            let (bound, count) = if !variadic && min_args == max_args {
                ("exactly", min_args)
            } else if n < min_args {
                ("at least", min_args)
            } else {
                ("at most", max_args)
            };
            if bundled {
                #[cfg(feature = "ext-intl")]
                crate::builtins::intl::zpp_failed(self, func);
            }
            self.throw_error(
                "ArgumentCountError",
                format!(
                    "{}() expects {bound} {count} argument{}, {n} given",
                    fname(),
                    if count == 1 { "" } else { "s" }
                ),
            );
            return false;
        }
        // named-arg gaps + defaults past the passed args: a defaulted param
        // beyond args.len() must be filled too (vm callers of
        // INIT_FUNC with defaults; addFromString's FL_OVERWRITE hid this
        // as ER_EXISTS before). invoke/invokeArgs parse their own args.
        let defaults_end = if own_zpp || !bundled && min_args < required {
            n
        } else {
            nparams
        };
        let mut i = n;
        while i < defaults_end {
            let p = &func.params[i];
            let first = match &p.default {
                Some(crate::constexpr::CExpr::Lit(value)) => value.clone(),
                // the `= UNKNOWN` cvalue sentinel is not a real default:
                // the arg stays absent and the body reads it as not passed
                // (array_keys' $filter_value, mt_rand()). Later positional
                // params must not be filled either — a pushed default would
                // shift the vec and turn has_arg(args, i) true for the
                // sentinel slot.
                Some(crate::constexpr::CExpr::Const { name, .. })
                    if name.as_bytes() == b"UNKNOWN" =>
                {
                    break;
                }
                Some(_) => {
                    let Some(v) = self.builtin_default(func, i) else {
                        return false;
                    };
                    v
                }
                None => {
                    self.throw_error(
                        "ArgumentCountError",
                        format!(
                            "{}(): Argument #{} (${}) not passed",
                            fname(),
                            i + 1,
                            p.name.to_string_lossy()
                        ),
                    );
                    return false;
                }
            };
            i += 1;
            // Append the following literals with the resolved value, but
            // publish the entire run before any expression can reenter.
            let start = i;
            while i < defaults_end
                && matches!(
                    func.params[i].default,
                    Some(crate::constexpr::CExpr::Lit(_))
                )
            {
                i += 1;
            }
            self.frames[idx]
                .builtin_args_mut()
                .push_default_run(Some(first), &func.params[start..i]);
        }
        if n == 0 && named.is_none() {
            return true;
        }
        // A hole can run a default expression and invalidate earlier type
        // checks. Only reuse the prefix when all supplied slots were defined.
        let supplied = n.min(nparams);
        let (defined, checked) =
            if bundled && !own_zpp && func.flags & acc::CUSTOM_ARGUMENT_CHECK == 0 {
                Self::builtin_prefix(self.frames[idx].builtin_args(), func, n, supplied)
            } else {
                (
                    self.frames[idx]
                        .builtin_args()
                        .matching_prefix(supplied, |v| !v.is_undef()),
                    0,
                )
            };
        if (defined < supplied || named.is_some())
            && !self.prepare_builtin_named(func, idx, defined..supplied, named, bundled)
        {
            return false;
        }
        own_zpp || checked == n || self.coerce_builtin_args(func, idx, checked..n, strict, bundled)
    }

    // Only named arguments can leave gaps or supply undeclared names.
    // A gap can evaluate PHP, so read each remaining slot again in order.
    #[inline(never)]
    fn prepare_builtin_named(
        &mut self,
        func: &FuncRef,
        idx: usize,
        remaining: std::ops::Range<usize>,
        named: Option<&ZArray>,
        bundled: bool,
    ) -> bool {
        let fname = || vm::errors::func_display_name(func);
        for i in remaining {
            let p = &func.params[i];
            if !self.frames[idx].builtin_args().is_defined(i) {
                if crate::builtins::zpp_unknown_default(p) {
                    self.throw_error(
                        "ArgumentCountError",
                        format!(
                            "{}(): Argument #{} (${}) must be passed explicitly, because the default value is not known",
                            fname(),
                            i + 1,
                            p.name.to_string_lossy()
                        ),
                    );
                    return false;
                }
                match &p.default {
                    Some(_) => {
                        let Some(v) = self.builtin_default(func, i) else {
                            return false;
                        };
                        drop(self.frames[idx].builtin_args().replace(i, v));
                    }
                    None => {
                        self.throw_error(
                            "ArgumentCountError",
                            format!(
                                "{}(): Argument #{} (${}) not passed",
                                fname(),
                                i + 1,
                                p.name.to_string_lossy()
                            ),
                        );
                        return false;
                    }
                }
            }
        }
        // `Z_PARAM_VARIADIC` rejects a name nobody declares
        // (`unexpected_extra_named_error`). `Z_PARAM_VARIADIC_WITH_NAMED`
        // (call_user_func, Closure::call, Reflection invoke/newInstance)
        // collects those names and forwards them.
        if let Some(named) = named
            && !named.is_empty()
            && !(bundled && Self::consumes_extra_named(func))
        {
            for (k, _) in named.iter() {
                let Key::Str(name) = &*k else { continue };
                let known = func
                    .params
                    .iter()
                    .any(|p| p.name.as_bytes().eq_ignore_ascii_case(name.as_bytes()));
                if !known {
                    self.throw_error(
                        "ArgumentCountError",
                        format!("{}() does not accept unknown named parameters", fname()),
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Framed parsers still need to find named holes after appending defaults.
    /// Check exact types under the same borrow, stopping at the first special
    /// parser or conversion. Later arguments may change during that conversion.
    fn builtin_prefix(args: &Arguments, func: &Func, n: usize, supplied: usize) -> (usize, usize) {
        let mut checked = 0;
        let mut exact = true;
        let defined = args.matching_prefix(supplied, |value| {
            if value.is_undef() {
                return false;
            }
            if exact {
                let i = checked;
                // ty() reads the live target of a reference. An exact
                // match needs no coercion or write through that alias.
                exact = func.params[i]
                    .ty
                    .as_ref()
                    .is_none_or(|ty| ty.accepts_scalar(value.ty()))
                    && !crate::builtins::zpp_path_arg(func, i + 1)
                    && crate::builtins::zpp_arg_override(func, i + 1, n).is_none();
                if exact {
                    checked += 1;
                }
            }
            true
        });
        (defined, if defined == supplied { checked } else { 0 })
    }

    /// Coerce the supplied arguments in order, leaving defaults untouched.
    /// Keep the full supplied count for arity-dependent parameter overrides.
    pub(super) fn coerce_builtin_args(
        &mut self,
        func: &FuncRef,
        idx: usize,
        remaining: std::ops::Range<usize>,
        strict: bool,
        bundled: bool,
    ) -> bool {
        let n = remaining.end;
        let nparams = func.num_params();
        let variadic = func.is_variadic();
        #[cfg(all(unix, feature = "ext-ev"))]
        let preserve_ev_scalars = !bundled
            && self.frames[idx].scope_entry().is_some_and(|class| {
                self.extensions.class_owner(class.lcname.as_bytes()) == Some("ev")
            });
        let custom_argument_check = if func.flags & acc::CUSTOM_ARGUMENT_CHECK != 0 {
            self.extensions.custom_argument_check(func.name.as_bytes())
        } else {
            None
        };
        for i in remaining {
            let p = if i < nparams {
                &func.params[i]
            } else if variadic {
                func.params.last().unwrap()
            } else {
                continue;
            };
            // by-ref args are still type-checked (ZPP derefs them), but the
            // coerced value must not replace the referenced slot
            let by_ref = p.by_ref;
            if custom_argument_check.is_some_and(|check| check(p)) {
                continue;
            }
            // ZPP's NUL check runs after the coercion, before the native body
            if bundled
                && crate::builtins::zpp_path_arg(func, i + 1)
                && let Zval::Str(s) = self.frames[idx].builtin_args().deref_value(i).unwrap()
                && s.as_bytes().contains(&0)
            {
                self.arg_value_error(i + 1, "must not contain any null bytes");
                return false;
            }
            // per-arg ZPP overrides (strtr's frameless forms, the raw-"zz"
            // hash_equals): the native side declares them, vm only applies
            let over = if bundled {
                crate::builtins::zpp_arg_override(func, i + 1, n)
            } else {
                #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
                let redis = crate::builtins::redis_zpp_arg_override(self, func, i + 1);
                #[cfg(not(all(not(target_os = "wasi"), feature = "ext-redis")))]
                let redis = None;
                redis
            };
            let t = match (&over, &p.ty) {
                (Some(o), _) => o,
                (None, Some(d)) => d,
                (None, None) => continue,
            };
            #[cfg(all(unix, feature = "ext-ev"))]
            let ev_path =
                preserve_ev_scalars && i == 0 && crate::builtins::ev::has_path_argument(func);
            #[cfg(not(all(unix, feature = "ext-ev")))]
            let ev_path = false;
            // already the declared type: skip the coercion/error scaffolding
            let val_ty = self.frames[idx].builtin_args().value_type(i).unwrap();
            if !ev_path
                && over.is_none()
                && (t.accepts_scalar(val_ty)
                    || (val_ty == crate::zval::Ty::Array
                        && t.mask & crate::types::mask::ARRAY != 0))
            {
                continue;
            }
            // the declared arginfo type, for the null deprecation message
            // ("ReflectionClass|string"); only needed when passing null.
            let declared = if matches!(val_ty, crate::zval::Ty::Null | crate::zval::Ty::Undef) {
                p.ty.as_ref().map(|d| d.to_string_plain())
            } else {
                None
            };
            // the frame keeps the arg: a trace rendered by the type error
            // below reads it
            let v = self.frames[idx].builtin_args().copy_value(i).unwrap();
            let declared_native_ref = by_ref && !bundled;
            let dereferenced;
            let checked = if declared_native_ref
                && matches!(&v, Zval::Ref(reference) if !reference.has_sources())
            {
                dereferenced = v.deref();
                &dereferenced
            } else {
                &v
            };
            match self.coerce_arg(checked, t, strict, true, func, i + 1, declared) {
                Some(nv) if declared_native_ref => {
                    if let Zval::Ref(reference) = &v
                        && !matches!(nv, Zval::Ref(_))
                    {
                        let replacement = Self::recv_replacement(&reference.borrow(), nv);
                        if let Some(replacement) = replacement {
                            reference.set(replacement);
                        }
                    }
                }
                Some(nv) if !by_ref => {
                    // coercion that keeps the same object cloned only to
                    // type-check. Replacing the slot drops the previous zval;
                    // that delref must not buffer a root (Fiber::__construct).
                    let same = matches!(
                        (&v, &nv),
                        (Zval::Obj(a), Zval::Obj(b)) if crate::object::ZObj::ptr_eq(a, b)
                    );
                    #[cfg(all(unix, feature = "ext-ev"))]
                    let preserve = preserve_ev_scalars
                        && matches!(&nv, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_));
                    let invalid_path =
                        ev_path && matches!(&nv, Zval::Str(path) if path.as_bytes().contains(&0));
                    let old = self.frames[idx]
                        .builtin_args()
                        .replace(i, nv)
                        .unwrap()
                        .into_value();
                    if invalid_path {
                        // The exception trace sees the string produced by ZPP.
                        drop(old);
                        self.arg_value_error(i + 1, "must not contain any null bytes");
                        return false;
                    }
                    #[cfg(all(unix, feature = "ext-ev"))]
                    if preserve {
                        let original = if old.is_ref() { old.deref() } else { old };
                        // PHP's numeric and boolean ZPP writes to a C local.
                        // Preserve the source value in this native frame's slots.
                        let slots = &mut self.frames[idx].slots;
                        slots.resize_undef(i + 1);
                        slots[i] = original;
                        continue;
                    }
                    if same {
                        if let Zval::Obj(o) = old {
                            o.drop_borrow();
                        }
                        if let Zval::Obj(o) = v {
                            o.drop_borrow();
                        }
                        continue;
                    }
                    drop(old);
                }
                Some(_) => {}
                None => return false,
            }
        }
        true
    }
}
