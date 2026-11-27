//! Constant expression evaluation (`zend_ast_evaluate`).

use std::rc::Rc;

use php_ast::BinOp;

use super::Vm;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::compile::expr::binop_code;
use crate::constexpr::{CClass, CExpr};
use crate::zval::{ZStr, Zval};

/// `scope->info.user.filename`, the file a const-expression error reports.
fn class_file(ce: &Rc<ClassEntry>) -> ZStr {
    ce.filename.clone().unwrap_or_default()
}

impl Vm<'_> {
    /// `zend_check_method_accessible` for a const-expression FCC: a
    /// non-public method needs the exact declaring scope.
    fn method_accessible_for(f: &crate::func::Func, scope: Option<&Rc<ClassEntry>>) -> bool {
        if f.flags & crate::func::acc::PUBLIC != 0 {
            return true;
        }
        if f.scope == scope.map(|s| s.id) {
            return true;
        }
        f.flags & crate::func::acc::PRIVATE == 0
            && f.scope
                .map(crate::class::class_by_id)
                .is_some_and(|root| super::objects::check_protected(&root, scope))
    }

    /// `zend_ast_evaluate` for `ZEND_AST_STATIC_CALL` with a
    /// `ZEND_AST_CALLABLE_CONVERT` argument list: every check here happens
    /// before the closure exists, so `__callStatic` never hides them.
    fn fcc_static_call(
        &mut self,
        ce: &Rc<ClassEntry>,
        method: &[u8],
        scope: Option<&Rc<ClassEntry>>,
    ) -> Option<super::Call> {
        use crate::func::acc;
        let lc = method.to_ascii_lowercase();
        let found = ce.methods.get(lc.as_slice()).cloned();
        let Some(f) = found else {
            if ce.magic.callstatic.is_some() {
                self.plain_error("Creating a callable for the magic __callStatic() method is not supported in constant expressions");
            } else {
                let mut m = b"Call to undefined method ".to_vec();
                m.extend_from_slice(&ce.name);
                m.extend_from_slice(b"::");
                m.extend_from_slice(method);
                m.extend_from_slice(b"()");
                self.throw_error_bytes("Error", &m);
            }
            return None;
        };
        if !Self::method_accessible_for(&f, scope) {
            if ce.magic.callstatic.is_some() {
                self.plain_error("Creating a callable for the magic __callStatic() method is not supported in constant expressions");
            } else {
                self.method_access_error(&f, scope);
            }
            return None;
        }
        if f.flags & acc::STATIC == 0 {
            self.plain_error(format!(
                "Non-static method {}() cannot be called statically",
                super::errors::func_display_name(&f)
            ));
            return None;
        }
        if f.flags & acc::ABSTRACT != 0 {
            self.plain_error(format!(
                "Cannot call abstract method {}()",
                super::errors::func_display_name(&f)
            ));
            return None;
        }
        if ce.is_trait() {
            self.deprecated(format!(
                "Calling static trait method {}::{} is deprecated, it should only be called on a class using the trait",
                f.scope
                    .map(|s| crate::class::class_by_id(s).name.to_string_lossy())
                    .unwrap_or_else(|| ce.name.to_string_lossy()),
                f.name.to_string_lossy()
            ));
            if self.exception.is_some() {
                return None;
            }
        }
        let mut c = super::Call::new(f);
        // `zend_create_fake_closure(fptr, fptr->scope, called_scope, NULL)`
        c.called_scope = Some(ce.clone());
        Some(c)
    }

    fn cclass(
        &mut self,
        c: &CClass,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
    ) -> Option<Rc<ClassEntry>> {
        match c {
            CClass::Named { name, .. } => self.lookup_class_or_error(name),
            CClass::SelfRef => match scope {
                Some(s) => Some(s.clone()),
                None => {
                    self.plain_error("Cannot access \"self\" when no class scope is active");
                    None
                }
            },
            CClass::Parent => match scope.and_then(|s| s.parent.clone()) {
                Some(p) => Some(p),
                None => {
                    self.plain_error(
                        "Cannot access \"parent\" when current class scope has no parent",
                    );
                    None
                }
            },
            CClass::Static => match called.or(scope) {
                Some(s) => Some(s.clone()),
                None => {
                    self.plain_error("Cannot access \"static\" when no class scope is active");
                    None
                }
            },
        }
    }

    /// Evaluate a constant expression. None = exception thrown.
    pub fn eval_const_expr(
        &mut self,
        e: &CExpr,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
    ) -> Option<Zval> {
        self.eval_const_expr_ex(e, scope, called, false)
    }

    /// `root`: `zval_update_constant_with_ctx` stores a bare unresolved name
    /// as ZEND_AST_CONSTANT and fetches it directly, without the lineno
    /// override an enclosing `zend_ast_evaluate_ex` would install.
    pub fn eval_const_expr_ex(
        &mut self,
        e: &CExpr,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
        root: bool,
    ) -> Option<Zval> {
        // zend_ast_evaluate_ex: an enclosing class puts every node under the
        // declaring file and that node's line.
        let override_loc = scope.is_some()
            && !matches!(e, CExpr::Lit(_))
            && !(root && matches!(e, CExpr::Const { .. }));
        let saved = override_loc.then(|| {
            let prev = self.const_expr_loc.clone();
            self.const_expr_loc = Some((class_file(scope.unwrap()), e.line()));
            prev
        });
        let r = self.eval_const_expr_inner(e, scope, called);
        if let Some(saved) = saved {
            self.const_expr_loc = saved;
        }
        r
    }

    fn eval_const_expr_inner(
        &mut self,
        e: &CExpr,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
    ) -> Option<Zval> {
        Some(match e {
            CExpr::Lit(v) => v.clone(),
            CExpr::Const { name, fallback, .. } => {
                if let Some(v) = self.lookup_constant(name, false) {
                    v
                } else if let Some(v) = fallback
                    .as_ref()
                    .and_then(|f| self.lookup_constant(f, false))
                {
                    v
                } else {
                    if self.exception.is_none() {
                        self.plain_error(format!(
                            "Undefined constant \"{}\"",
                            name.to_string_lossy()
                        ));
                    }
                    return None;
                }
            }
            CExpr::ClassConst {
                class, src, name, ..
            } => {
                let n = self.eval_const_expr(name, scope, called)?;
                let Zval::Str(n) = n else {
                    self.type_error(format!(
                        "Cannot use value of type {} as class constant name",
                        n.value_name()
                    ));
                    return None;
                };
                let ce = self.cclass(class, scope, called)?;
                // an "Undefined constant" here names the class as written
                // (zend_constants.c:344). `zend_get_constant_ex` reports the
                // deprecation even while a constant expression is evaluated,
                // guarded against recursion (GH-17711); the silent flag only
                // covers class-constant evaluation itself, so the guard here
                // is a stack check around the diagnostic
                // const-expr fetches are `zend_get_class_constant_ex`: they mark
                // the constant visited. The VM opcode does not.
                let v = self.class_constant_named(&ce, &n, scope, false, src, true)?;
                v
            }
            CExpr::ClassName(c) => {
                // `ZEND_AST_CLASS_NAME`: no scope always says "self", even for
                // `parent::class`. A missing parent says "use", not "access".
                if scope.is_none() {
                    self.plain_error("Cannot use \"self\" when no class scope is active");
                    return None;
                }
                if matches!(c, CClass::Parent) && scope.and_then(|s| s.parent.as_ref()).is_none() {
                    self.plain_error(
                        "Cannot use \"parent\" when current class scope has no parent",
                    );
                    return None;
                }
                let ce = self.cclass(c, scope, called)?;
                Zval::Str(ce.name.clone())
            }
            CExpr::Binary(op, a, b, _) => {
                let x = self.eval_const_expr(a, scope, called)?;
                let y = self.eval_const_expr(b, scope, called)?;
                let code = binop_code(*op);
                let r = match op {
                    BinOp::Greater | BinOp::GreaterOrEqual => self.binary_op(code, &y, &x),
                    _ => self.binary_op(code, &x, &y),
                };
                if self.exception.is_some() {
                    return None;
                }
                r
            }
            CExpr::And(a, b) => {
                let x = self.eval_const_expr(a, scope, called)?;
                if !self.is_true(&x) {
                    return Some(Zval::Bool(false));
                }
                let y = self.eval_const_expr(b, scope, called)?;
                Zval::Bool(self.is_true(&y))
            }
            CExpr::Or(a, b) => {
                let x = self.eval_const_expr(a, scope, called)?;
                if self.is_true(&x) {
                    return Some(Zval::Bool(true));
                }
                let y = self.eval_const_expr(b, scope, called)?;
                Zval::Bool(self.is_true(&y))
            }
            CExpr::Not(a) => {
                let x = self.eval_const_expr(a, scope, called)?;
                Zval::Bool(!self.is_true(&x))
            }
            CExpr::BitNot(a) => {
                let x = self.eval_const_expr(a, scope, called)?;
                let r = self.bw_not(&x);
                if self.exception.is_some() {
                    return None;
                }
                r
            }
            CExpr::Neg(a) | CExpr::Plus(a) => {
                let x = self.eval_const_expr(a, scope, called)?;
                let m = Zval::Long(if matches!(e, CExpr::Neg(_)) { -1 } else { 1 });
                let r = self.binary_op(crate::opcode::Opcode::Mul, &x, &m);
                if self.exception.is_some() {
                    return None;
                }
                r
            }
            CExpr::Ternary(c, t, f) => {
                let cv = self.eval_const_expr(c, scope, called)?;
                if self.is_true(&cv) {
                    match t {
                        Some(t) => self.eval_const_expr(t, scope, called)?,
                        None => cv,
                    }
                } else {
                    self.eval_const_expr(f, scope, called)?
                }
            }
            CExpr::Coalesce(a, b) => {
                let x = self.eval_const_expr_is(a, scope, called)?;
                if !x.is_null() {
                    x
                } else {
                    self.eval_const_expr(b, scope, called)?
                }
            }
            CExpr::Array(items, _) => {
                let mut arr = ZArray::new();
                for it in items {
                    // `zend_ast_evaluate_ex` (zend_ast.c:844) evaluates the
                    // element's key before its value, so an undefined constant
                    // in the key wins
                    let key = match &it.key {
                        Some(k) => {
                            let kv = self.eval_const_expr(k, scope, called)?;
                            Some(self.dim_to_key(&kv, super::execute::DimCtx::ArrayLiteral)?)
                        }
                        None => None,
                    };
                    let v = self.eval_const_expr(&it.val, scope, called)?;
                    if it.unpack {
                        match v {
                            Zval::Arr(a) => {
                                for (k, x) in a.iter() {
                                    match &*k {
                                        Key::Int(_) => {
                                            if arr.push(x.clone()).is_none() {
                                                self.plain_error("Cannot add element to the array as the next element is already occupied");
                                                return None;
                                            }
                                        }
                                        k => {
                                            arr.set(k.clone(), x.clone());
                                        }
                                    }
                                }
                            }
                            _ => {
                                self.plain_error(
                                    "Only arrays can be unpacked in constant expression",
                                );
                                return None;
                            }
                        }
                        continue;
                    }
                    match key {
                        Some(key) => {
                            arr.set(key, v);
                        }
                        None => {
                            if arr.push(v).is_none() {
                                self.plain_error("Cannot add element to the array as the next element is already occupied");
                                return None;
                            }
                        }
                    }
                }
                Zval::arr(arr)
            }
            CExpr::Dim(a, k, _) => {
                let c = self.eval_const_expr(a, scope, called)?;
                if c.is_null() && Self::const_chain_is_nullsafe(a) {
                    return Some(Zval::Null);
                }
                let k = self.eval_const_expr(k, scope, called)?;
                // `zend_ast.c` ZEND_AST_DIM: objects are rejected in const exprs
                // (ArrayAccess / offsetGet never runs here)
                if matches!(c, Zval::Obj(_)) {
                    self.plain_error("Cannot use [] on objects in constant expression");
                    return None;
                }
                let r = self.fetch_dim_read(&c, &k, false);
                if self.exception.is_some() {
                    return None;
                }
                r
            }
            CExpr::New { class, args } => {
                let ce = self.cclass(class, scope, called)?;
                let o = self.instantiate(&ce)?;
                let mut argv = ZArray::new();
                for (n, a) in args {
                    let v = self.eval_const_expr(a, scope, called)?;
                    match n {
                        Some(n) => {
                            // a ZArray collapses two string keys, so the
                            // duplicate has to be reported before the insert
                            if argv.query_str(n.as_bytes(), |_| ()).is_some() {
                                self.plain_error(format!(
                                    "Named parameter ${} overwrites previous argument",
                                    n.to_string_lossy()
                                ));
                                return None;
                            }
                            argv.set(Key::Str(n.clone()), v);
                        }
                        None => {
                            argv.push(v);
                        }
                    }
                }
                if let Some(ctor) = ce.magic.ctor.clone() {
                    let mut call = super::Call::new(ctor);
                    call.this = Some(o.clone());
                    call.called_scope = Some(ce.clone());
                    call.is_ctor = true;
                    let fi = self.frames.len().saturating_sub(1);
                    let _ = fi;
                    // positional + named
                    let cb = Zval::Null;
                    let _ = cb;
                    for (k, v) in argv.iter() {
                        match &*k {
                            Key::Int(_) => call.args.push(v.clone()),
                            Key::Str(s) => {
                                let idx = call.func.params.iter().position(|p| p.name == *s);
                                match idx {
                                    Some(i) => {
                                        if i < call.args.len() && !call.args[i].is_undef() {
                                            self.plain_error(format!(
                                                "Named parameter ${} overwrites previous argument",
                                                s.to_string_lossy()
                                            ));
                                            return None;
                                        }
                                        while call.args.len() <= i {
                                            call.args.push(Zval::Undef);
                                        }
                                        call.args[i] = v.clone();
                                    }
                                    None => {
                                        self.plain_error(format!(
                                            "Unknown named parameter ${}",
                                            s.to_string_lossy()
                                        ));
                                        return None;
                                    }
                                }
                                call.has_named = true;
                            }
                        }
                    }
                    let fi = self.frames.len() - 1;
                    self.do_call(fi, call, crate::opcode::Operand::Unused, false, true);
                    if self.exception.is_some() {
                        return None;
                    }
                } else if !argv.is_empty() {
                    // no constructor: arguments are ignored
                }
                Zval::Obj(o)
            }
            CExpr::Prop {
                obj,
                name,
                nullsafe,
                ..
            } => {
                let o = self.eval_const_expr(obj, scope, called)?;
                if o.is_null() && (*nullsafe || Self::const_chain_is_nullsafe(obj)) {
                    return Some(Zval::Null);
                }
                let n = self.eval_const_expr(name, scope, called)?;
                let Some(n) = self.to_zstr(&n) else {
                    return None;
                };
                match &o {
                    Zval::Obj(ob) if ob.ce().is_enum() => {
                        let ob = ob.clone();
                        let r = self.read_property(&ob, &n, scope, false);
                        if self.exception.is_some() {
                            return None;
                        }
                        r
                    }
                    Zval::Obj(_) => {
                        self.plain_error(
                            "Fetching properties on non-enums in constant expressions is not allowed",
                        );
                        return None;
                    }
                    // a non-object container warns and yields null; only a
                    // non-enum object is a hard error (zend_ast.c:1202)
                    other => {
                        let t = match other {
                            Zval::Undef | Zval::Null => "null".to_string(),
                            v => v.value_name(),
                        };
                        self.warn(format!(
                            "Attempt to read property \"{}\" on {t}",
                            n.to_string_lossy()
                        ));
                        Zval::Null
                    }
                }
            }
            CExpr::Cast(k, a) => {
                let v = self.eval_const_expr(a, scope, called)?;
                let ext = match k {
                    php_ast::CastKind::Int => crate::compile::expr::CAST_LONG,
                    php_ast::CastKind::Float => crate::compile::expr::CAST_DOUBLE,
                    php_ast::CastKind::String => crate::compile::expr::CAST_STRING,
                    php_ast::CastKind::Array => crate::compile::expr::CAST_ARRAY,
                    php_ast::CastKind::Object => crate::compile::expr::CAST_OBJECT,
                    php_ast::CastKind::Bool => crate::compile::expr::CAST_BOOL,
                    php_ast::CastKind::NonCanonical(c) => match c {
                        php_ast::CanonCast::Int => crate::compile::expr::CAST_LONG,
                        php_ast::CanonCast::Float => crate::compile::expr::CAST_DOUBLE,
                        php_ast::CanonCast::String => crate::compile::expr::CAST_STRING,
                        php_ast::CanonCast::Bool => crate::compile::expr::CAST_BOOL,
                    },
                    php_ast::CastKind::Null => crate::compile::expr::CAST_NULL,
                };
                let r = self.cast(ext, &v);
                if self.exception.is_some() {
                    return None;
                }
                r
            }
            CExpr::Closure(f) => {
                let c = self.create_closure_static(f.clone(), scope.cloned());
                Zval::Obj(c)
            }
            CExpr::FuncRef {
                name, attr, cache, ..
            } => {
                // `zend_ast_evaluate`: the resolved `fptr` is memoized on the
                // AST node; an unqualified name inside a namespace falls back
                // to the global function only while it is the one found
                let mut f = cache.borrow().clone();
                if f.is_none() {
                    let mut found = self.find_function(name);
                    if found.is_none() && *attr != crate::constexpr::NameAttr::Fq {
                        if let Some(p) = name.iter().rposition(|&c| c == b'\\') {
                            found = self.find_function(&name[p + 1..]);
                        }
                    }
                    let Some(found) = found else {
                        self.plain_error(format!(
                            "Call to undefined function {}()",
                            name.to_string_lossy()
                        ));
                        return None;
                    };
                    *cache.borrow_mut() = Some(found.clone());
                    f = Some(found);
                }
                let call = super::Call::new(f?);
                Zval::Obj(self.closure_from_call(call)?)
            }
            CExpr::StaticMethodRef { class, method, .. } => {
                let ce = self.cclass(class, scope, called)?;
                let call = self.fcc_static_call(&ce, method, scope)?;
                Zval::Obj(self.closure_from_call(call)?)
            }
            CExpr::TraitClass => match scope.or(called) {
                Some(s) => Zval::Str(s.name.clone()),
                None => Zval::Str(ZStr::empty()),
            },
            CExpr::Error(msg) => {
                self.plain_error(msg.clone());
                return None;
            }
        })
    }

    fn const_chain_is_nullsafe(e: &CExpr) -> bool {
        match e {
            CExpr::Prop { obj, nullsafe, .. } => *nullsafe || Self::const_chain_is_nullsafe(obj),
            CExpr::Dim(obj, _, _) => Self::const_chain_is_nullsafe(obj),
            _ => false,
        }
    }

    /// `??` left side: missing keys/props are null without warnings.
    fn eval_const_expr_is(
        &mut self,
        e: &CExpr,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
    ) -> Option<Zval> {
        match e {
            CExpr::Dim(a, k, _) => {
                let c = self.eval_const_expr_is(a, scope, called)?;
                let k = self.eval_const_expr(k, scope, called)?;
                if matches!(c, Zval::Obj(_)) {
                    self.plain_error("Cannot use [] on objects in constant expression");
                    return None;
                }
                let r = self.fetch_dim_read(&c, &k, true);
                if self.exception.is_some() {
                    return None;
                }
                Some(r)
            }
            other => self.eval_const_expr(other, scope, called),
        }
    }
}
