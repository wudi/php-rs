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

impl Vm {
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
        // zend_ast.c:569: an enclosing class puts every node under the
        // declaring file and its own line, which an exception reports
        let saved = match scope {
            Some(ce) if !matches!(e, CExpr::Lit(_)) => {
                let prev = self.const_expr_loc.clone();
                self.const_expr_loc = Some((class_file(ce), e.line()));
                prev
            }
            _ => None,
        };
        let r = self.eval_const_expr_inner(e, scope, called);
        if scope.is_some() && !matches!(e, CExpr::Lit(_)) {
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
            CExpr::Const { name, fallback } => {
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
                let ce = self.cclass(class, scope, called)?;
                let n = self.eval_const_expr(name, scope, called)?;
                let Zval::Str(n) = n else {
                    self.type_error(format!(
                        "Cannot use value of type {} as class constant name",
                        n.value_name()
                    ));
                    return None;
                };
                // an "Undefined constant" here names the class as written
                // (zend_constants.c:344). `zend_get_constant_ex` reports the
                // deprecation even while a constant expression is evaluated,
                // guarded against recursion (GH-17711); the silent flag only
                // covers class-constant evaluation itself, so the guard here
                // is a stack check around the diagnostic
                let v = self.class_constant_named(&ce, &n, scope, false, src)?;
                v
            }
            CExpr::ClassName(c) => {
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
            CExpr::Array(items) => {
                let mut arr = ZArray::new();
                for it in items {
                    let v = self.eval_const_expr(&it.val, scope, called)?;
                    if it.unpack {
                        match v {
                            Zval::Arr(a) => {
                                for (k, x) in a.iter() {
                                    match k {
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
                    match &it.key {
                        Some(k) => {
                            let kv = self.eval_const_expr(k, scope, called)?;
                            let key = self.dim_to_key(&kv, super::execute::DimCtx::ArrayLiteral)?;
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
            CExpr::Dim(a, k) => {
                let c = self.eval_const_expr(a, scope, called)?;
                let k = self.eval_const_expr(k, scope, called)?;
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
                        match k {
                            Key::Int(_) => call.args.push(v.clone()),
                            Key::Str(s) => {
                                let idx = call.func.params.iter().position(|p| p.name == *s);
                                match idx {
                                    Some(i) => {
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
            } => {
                let o = self.eval_const_expr(obj, scope, called)?;
                if *nullsafe && o.is_null() {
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
            CExpr::FuncRef { name, fallback } => {
                let f = self
                    .find_function(name)
                    .or_else(|| fallback.as_ref().and_then(|fb| self.find_function(fb)));
                match f {
                    Some(f) => {
                        let call = super::Call::new(f);
                        Zval::Obj(self.closure_from_call(call)?)
                    }
                    None => {
                        self.plain_error(format!(
                            "Call to undefined function {}()",
                            name.to_string_lossy()
                        ));
                        return None;
                    }
                }
            }
            CExpr::StaticMethodRef { class, method } => {
                let ce = self.cclass(class, scope, called)?;
                let fi = self.frames.len() - 1;
                let call = self.static_call_for(fi, &ce, method, None)?;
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

    /// `??` left side: missing keys/props are null without warnings.
    fn eval_const_expr_is(
        &mut self,
        e: &CExpr,
        scope: Option<&Rc<ClassEntry>>,
        called: Option<&Rc<ClassEntry>>,
    ) -> Option<Zval> {
        match e {
            CExpr::Dim(a, k) => {
                let c = self.eval_const_expr_is(a, scope, called)?;
                let k = self.eval_const_expr(k, scope, called)?;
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
