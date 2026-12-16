//! Constant expressions: AST → `CExpr` (`compile_const_expr`).

use php_ast::{ArraySyntax, CastKind, Expr, ExprKind, MagicConst, MemberName, NameKind, UnaryOp};

use super::{CResult, Compiler, ConstDecl, FnKind, err};
use crate::constexpr::{CArrayItem, CClass, CExpr, NameAttr};
use crate::zval::{ZStr, Zval};

const INVALID: &str = "Constant expression contains invalid operations";

impl<'e> Compiler<'e> {
    pub(crate) fn compile_const_expr(&mut self, e: &Expr) -> CResult<CExpr> {
        self.compile_const_expr_ex(e, true)
    }

    /// `allow_new`: `new` is permitted (params, globals, attributes,
    /// static vars) vs class constants / property defaults.
    pub(crate) fn compile_const_expr_ex(&mut self, e: &Expr, allow_new: bool) -> CResult<CExpr> {
        self.compile_decl_expr(e, allow_new, &[])
    }

    pub(super) fn compile_decl_expr(
        &mut self,
        e: &Expr,
        allow_new: bool,
        constants: &[ConstDecl],
    ) -> CResult<CExpr> {
        // Like try_ct_eval_array, only replace an entire declaration array
        // when every element and key is safe to evaluate at compile time.
        let filename = (!allow_new && matches!(e.kind, ExprKind::Array(..)))
            .then_some(self.filename.as_bytes());
        if let Some(v) = Self::literal_value_in(e, filename) {
            return Ok(CExpr::Lit(v));
        }
        self.cexpr(e, allow_new, constants)
    }

    /// Static var initializer: Some if it's a constant expression.
    pub(crate) fn try_const_expr(&mut self, e: &Expr) -> CResult<Option<CExpr>> {
        if !Self::is_const_expr_shape(e) {
            return Ok(None);
        }
        match self.compile_const_expr_ex(e, true) {
            Ok(c) => Ok(Some(c)),
            Err(_) => Ok(None),
        }
    }

    fn is_const_expr_shape(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Const(_)
            | ExprKind::Magic(_) => true,
            ExprKind::ClassConst(c, n) => {
                matches!(c.kind, ExprKind::Name(_)) && matches!(n, MemberName::Ident(_))
            }
            ExprKind::Array(s, items) => {
                *s != ArraySyntax::List
                    && items.iter().all(|i| match i {
                        Some(i) => {
                            !i.by_ref
                                && i.key.as_ref().is_none_or(Self::is_const_expr_shape)
                                && Self::is_const_expr_shape(&i.value)
                        }
                        None => false,
                    })
            }
            ExprKind::Binary(_, a, b)
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b)
            | ExprKind::Coalesce(a, b) => {
                Self::is_const_expr_shape(a) && Self::is_const_expr_shape(b)
            }
            ExprKind::Unary(_, a) | ExprKind::Parenthesized(a) => Self::is_const_expr_shape(a),
            ExprKind::Conditional(a, b, c) => {
                Self::is_const_expr_shape(a)
                    && b.as_ref().is_none_or(|b| Self::is_const_expr_shape(b))
                    && Self::is_const_expr_shape(c)
            }
            ExprKind::Dim(a, Some(b)) => {
                Self::is_const_expr_shape(a) && Self::is_const_expr_shape(b)
            }
            ExprKind::New(c, args) => {
                matches!(c.kind, ExprKind::Name(_))
                    && args.as_ref().is_some_and(|args| {
                        args.iter()
                            .all(|a| !a.unpack && Self::is_const_expr_shape(&a.value))
                    })
            }
            _ => false,
        }
    }

    /// `compile_const_expr_class_const` rewrites the name node and marks
    /// it `NAME_FQ` whenever resolution changed the spelling, so the
    /// export prints a leading `\`.
    fn name_attr(n: &php_ast::Name, resolved: &ZStr) -> NameAttr {
        if n.kind == NameKind::FullyQualified || resolved.as_bytes() != n.text {
            NameAttr::Fq
        } else if n.kind == NameKind::Relative {
            NameAttr::Relative
        } else {
            NameAttr::NotFq
        }
    }

    /// `compile_const_expr_fcc` marks a name it resolved to a fully
    /// qualified one as `NAME_FQ`, so the export prints a leading `\`.
    fn func_name_attr(&self, n: &php_ast::Name) -> NameAttr {
        let fq = match n.kind {
            NameKind::FullyQualified | NameKind::Relative => true,
            NameKind::Unqualified => {
                n.text.contains(&b'\\') || self.use_fn.contains_key(&n.text.to_ascii_lowercase())
            }
        };
        if fq { NameAttr::Fq } else { NameAttr::NotFq }
    }

    fn cclass(&mut self, c: &Expr, line: u32, what: &str) -> CResult<CClass> {
        match &c.kind {
            ExprKind::Name(n) => {
                if n.kind == NameKind::Unqualified && !n.text.contains(&b'\\') {
                    match n.text.to_ascii_lowercase().as_slice() {
                        b"self" => {
                            self.check_class_scope("self", line)?;
                            return Ok(CClass::SelfRef);
                        }
                        b"parent" => {
                            self.check_class_scope("parent", line)?;
                            // `ensure_valid_class_fetch_type` for a
                            // `::class` name; `parent::CONST` stays unresolved
                            // and fails at run time instead
                            if what == "class"
                                && let Some(c) = self.attr_scope.as_ref().or(self.class_ctx.last())
                                && !c.has_parent
                                && !c.is_trait
                            {
                                return err(
                                    "Cannot use \"parent\" when current class scope has no parent",
                                    line,
                                );
                            }
                            return Ok(CClass::Parent);
                        }
                        b"static" => {
                            // `compile_const_expr_class_const` says
                            // "static::"; the class-reference path says "static"
                            return err(
                                if what == "constant" {
                                    "\"static::\" is not allowed in compile-time constants"
                                } else {
                                    "\"static\" is not allowed in compile-time constants"
                                },
                                line,
                            );
                        }
                        _ => {}
                    }
                }
                let name = self.resolve_class_name(n, line)?;
                Ok(CClass::Named {
                    attr: Self::name_attr(n, &name),
                    name,
                })
            }
            _ => {
                let _ = what;
                err(
                    "Dynamic class names are not allowed in compile-time class constant references",
                    line,
                )
            }
        }
    }

    fn cexpr(&mut self, e: &Expr, allow_new: bool, constants: &[ConstDecl]) -> CResult<CExpr> {
        let line = e.line;
        if let Some(v) = Self::literal_value(e) {
            return Ok(CExpr::Lit(v));
        }
        let b = |x: CExpr| Box::new(x);
        Ok(match &e.kind {
            ExprKind::Int(i) => CExpr::Lit(Zval::Long(*i)),
            ExprKind::Float(f) => CExpr::Lit(Zval::Double(*f)),
            ExprKind::Str(s) => CExpr::Lit(Zval::Str(ZStr::from_slice(s))),
            ExprKind::Const(n) | ExprKind::Name(n) => {
                // compile_const_expr_const: the constant node becomes
                // AST_CONSTANT with the current lineno, so the enclosing
                // DECLARE_CONST op keeps this line
                self.line = line;
                if n.text.eq_ignore_ascii_case(b"__COMPILER_HALT_OFFSET__")
                    && let Some(off) = self.halt_offset
                {
                    return Ok(CExpr::Lit(Zval::Long(off as i64)));
                }
                let (name, fallback) = self.resolve_const_name(n);
                CExpr::Const {
                    name,
                    fallback,
                    line,
                }
            }
            ExprKind::Magic(m) => match m {
                MagicConst::Class => match self.attr_scope.as_ref().or(self.class_ctx.last()) {
                    Some(c) if c.is_trait => CExpr::TraitClass,
                    Some(c) => CExpr::Lit(Zval::Str(c.name.clone())),
                    None => {
                        if self
                            .fns
                            .iter()
                            .any(|f| matches!(f.kind, FnKind::Closure | FnKind::Arrow))
                        {
                            CExpr::TraitClass
                        } else {
                            CExpr::Lit(Zval::empty_str())
                        }
                    }
                },
                _ => {
                    // evaluate like a runtime magic constant (all compile-time literals)
                    let op = self.compile_expr(e)?;
                    match op {
                        crate::opcode::Operand::Const(i) => {
                            CExpr::Lit(self.cur().literals[i as usize].clone())
                        }
                        _ => return err(INVALID, line),
                    }
                }
            },
            ExprKind::ClassConst(c, n) => {
                if let MemberName::Ident(id) = n
                    && id.eq_ignore_ascii_case(b"class")
                {
                    let cc = match &c.kind {
                        ExprKind::Name(nm)
                            if nm.kind == NameKind::Unqualified
                                && nm.text.eq_ignore_ascii_case(b"static") =>
                        {
                            return err(
                                "static::class cannot be used for compile-time class name resolution",
                                line,
                            );
                        }
                        ExprKind::Name(_) => self.cclass(c, line, "class")?,
                        // `compile_const_expr_class_name`
                        _ => {
                            return err(
                                "(expression)::class cannot be used in constant expressions",
                                line,
                            );
                        }
                    };
                    return Ok(match cc {
                        CClass::Named { name, .. } => CExpr::Lit(Zval::Str(name)),
                        CClass::SelfRef => {
                            match self.attr_scope.as_ref().or(self.class_ctx.last()) {
                                Some(ctx)
                                    if !ctx.is_trait
                                        && !self.attr_in_closure
                                        && !matches!(
                                            self.cur_kind(),
                                            FnKind::Closure | FnKind::Arrow
                                        ) =>
                                {
                                    CExpr::Lit(Zval::Str(ctx.name.clone()))
                                }
                                _ => CExpr::ClassName(CClass::SelfRef),
                            }
                        }
                        other => CExpr::ClassName(other),
                    });
                }
                // `eval_const_expr` folds a constant class expression
                // first: a non-string constant is the compile "Illegal class
                // name" when the member name is a constant string, and the
                // thrown "Class name must be..." otherwise. A constant string
                // is used verbatim, with no namespace resolution.
                let member_is_string = match n {
                    MemberName::Ident(_) => true,
                    MemberName::Expr(x) => {
                        matches!(Self::literal_value(x), Some(Zval::Str(_)))
                    }
                };
                let class = match Self::literal_value(c) {
                    Some(Zval::Str(s)) => CClass::Named {
                        name: s,
                        attr: NameAttr::Fq,
                    },
                    Some(_) => {
                        return err(
                            if member_is_string {
                                "Illegal class name"
                            } else {
                                "Class name must be a valid object or a string"
                            },
                            line,
                        );
                    }
                    None => self.cclass(c, line, "constant")?,
                };
                // try_ct_eval_class_const can substitute an earlier declaration.
                // Forward references retain their scope-dependent expression.
                if matches!(class, CClass::SelfRef)
                    && let MemberName::Ident(id) = n
                    && let Some(previous) = constants
                        .iter()
                        .find(|k| k.name.as_bytes() == id.as_slice())
                    && previous.flags & crate::func::acc::DEPRECATED == 0
                    && let CExpr::Lit(value) = &previous.expr
                {
                    return Ok(CExpr::Lit(value.clone()));
                }
                // the name a const-expr error prints: `self`/`parent` verbatim,
                // otherwise the resolved class name (compile.c:11344)
                let src = match (&class, &c.kind) {
                    (CClass::Named { name, .. }, _) => name.clone(),
                    (_, ExprKind::Name(nm)) => ZStr::from_slice(&nm.text),
                    _ => ZStr::empty(),
                };
                let name = match n {
                    MemberName::Ident(i) => CExpr::Lit(Zval::Str(ZStr::from_slice(i))),
                    MemberName::Expr(x) => self.cexpr(x, allow_new, constants)?,
                };
                CExpr::ClassConst {
                    class,
                    src,
                    line,
                    name: b(name),
                }
            }
            ExprKind::Binary(op, l, r) => CExpr::Binary(
                *op,
                b(self.cexpr(l, allow_new, constants)?),
                b(self.cexpr(r, allow_new, constants)?),
                line,
            ),
            ExprKind::And(l, r) => CExpr::And(
                b(self.cexpr(l, allow_new, constants)?),
                b(self.cexpr(r, allow_new, constants)?),
            ),
            ExprKind::Or(l, r) => CExpr::Or(
                b(self.cexpr(l, allow_new, constants)?),
                b(self.cexpr(r, allow_new, constants)?),
            ),
            ExprKind::Unary(op, a) => {
                let x = b(self.cexpr(a, allow_new, constants)?);
                match op {
                    UnaryOp::BoolNot => CExpr::Not(x),
                    UnaryOp::BitNot => CExpr::BitNot(x),
                    UnaryOp::Minus => CExpr::Neg(x),
                    UnaryOp::Plus => CExpr::Plus(x),
                }
            }
            ExprKind::Conditional(c, t, f) => CExpr::Ternary(
                b(self.cexpr(c, allow_new, constants)?),
                match t {
                    Some(t) => Some(b(self.cexpr(t, allow_new, constants)?)),
                    None => None,
                },
                b(self.cexpr(f, allow_new, constants)?),
            ),
            ExprKind::Coalesce(l, r) => CExpr::Coalesce(
                b(self.cexpr(l, allow_new, constants)?),
                b(self.cexpr(r, allow_new, constants)?),
            ),
            ExprKind::Array(syntax, items) => {
                if *syntax == ArraySyntax::List {
                    return err(INVALID, line);
                }
                let mut out = Vec::new();
                for (i, it) in items.iter().enumerate() {
                    let Some(it) = it else {
                        // `try_ct_eval_array`: report at the line of the
                        // last non-empty element
                        let ln = items[..i]
                            .iter()
                            .rev()
                            .flatten()
                            .next()
                            .map_or(line, Self::array_item_line);
                        return err("Cannot use empty array elements in arrays", ln);
                    };
                    if it.by_ref {
                        return err("Cannot use reference in constant expression", line)
                            .or(err(INVALID, line));
                    }
                    out.push(CArrayItem {
                        key: match &it.key {
                            Some(k) => Some(self.cexpr(k, allow_new, constants)?),
                            None => None,
                        },
                        val: self.cexpr(&it.value, allow_new, constants)?,
                        unpack: it.unpack,
                    });
                }
                CExpr::Array(out, line)
            }
            ExprKind::Dim(_, None) => return err("Cannot use [] for reading", line),
            ExprKind::Dim(a, Some(i)) => CExpr::Dim(
                b(self.cexpr(a, allow_new, constants)?),
                b(self.cexpr(i, allow_new, constants)?),
                line,
            ),
            ExprKind::New(c, args) => {
                if !allow_new {
                    return err("New expressions are not supported in this context", line);
                }
                let Some(args) = args.as_ref() else {
                    return err("Cannot create Closure for new expression", line);
                };
                let class = match &c.kind {
                    ExprKind::Name(n) => {
                        if n.kind == NameKind::Unqualified && !n.text.contains(&b'\\') {
                            match n.text.to_ascii_lowercase().as_slice() {
                                b"static" => {
                                    return err(
                                        "\"static\" is not allowed in compile-time constants",
                                        line,
                                    );
                                }
                                b"self" => CClass::SelfRef,
                                b"parent" => CClass::Parent,
                                _ => CClass::Named {
                                    attr: NameAttr::NotFq,
                                    name: self.resolve_class_name(n, line)?,
                                },
                            }
                        } else {
                            {
                                let name = self.resolve_class_name(n, line)?;
                                CClass::Named {
                                    attr: Self::name_attr(n, &name),
                                    name,
                                }
                            }
                        }
                    }
                    _ => return err("Cannot use dynamic class name in constant expression", line),
                };
                let mut a = Vec::new();
                // `compile_const_expr_args`
                let mut seen_named = false;
                for arg in args {
                    if arg.unpack {
                        return err(
                            "Argument unpacking in constant expressions is not supported",
                            line,
                        );
                    }
                    if arg.name.is_some() {
                        seen_named = true;
                    } else if seen_named {
                        return err("Cannot use positional argument after named argument", line);
                    }
                    a.push((
                        arg.name.as_ref().map(|n| ZStr::from_slice(n)),
                        self.cexpr(&arg.value, allow_new, constants)?,
                    ));
                }
                CExpr::New { class, args: a }
            }
            ExprKind::NewAnon(..) => {
                return err("Cannot use anonymous class in constant expression", line);
            }
            ExprKind::Prop(o, n) | ExprKind::NullsafeProp(o, n) => CExpr::Prop {
                obj: b(self.cexpr(o, allow_new, constants)?),
                name: b(match n {
                    MemberName::Ident(i) => CExpr::Lit(Zval::Str(ZStr::from_slice(i))),
                    MemberName::Expr(x) => self.cexpr(x, allow_new, constants)?,
                }),
                nullsafe: matches!(e.kind, ExprKind::NullsafeProp(..)),
                line,
            },
            ExprKind::Cast(k, a) => {
                // `eval_const_expr`, CAST with IS_NULL
                if *k == CastKind::Null {
                    return err("The (unset) cast is no longer supported", line);
                }
                // `compile_const_expr_cast`: only with `allow_dynamic`
                if *k == CastKind::Object && !allow_new {
                    return err("Object casts are not supported in this context", line);
                }
                CExpr::Cast(*k, b(self.cexpr(a, allow_new, constants)?))
            }
            ExprKind::Parenthesized(a) => return self.cexpr(a, allow_new, constants),
            ExprKind::Closure(c) => {
                if !c.is_static {
                    return err("Closures in constant expressions must be static", line);
                }
                if !c.uses.is_empty() {
                    return err("Cannot use(...) variables in constant expression", line);
                }
                // compile into a throwaway context and lift the function out
                let op = self.compile_closure_expr(c, line)?;
                let _ = op;
                let f = self.cur().funcs.last().unwrap().clone();
                // remove the emitted DeclareLambdaFunction (unused here)
                self.cur().ops.pop();
                CExpr::Closure(f)
            }
            ExprKind::Call(callee, None) => {
                let (name, attr) = match &callee.kind {
                    ExprKind::Name(n) => (self.resolve_function_name(n).0, self.func_name_attr(n)),
                    // `eval_const_expr` has already folded a literal
                    // callee into a zval; anything else is still an AST node
                    _ => match Self::literal_value(callee) {
                        Some(Zval::Str(s)) => (s, NameAttr::Fq),
                        Some(_) => return err("Illegal function name", line),
                        None => {
                            return err(
                                "Cannot use dynamic function name in constant expression",
                                line,
                            );
                        }
                    },
                };
                CExpr::FuncRef {
                    name,
                    attr,
                    line,
                    cache: Default::default(),
                }
            }
            ExprKind::StaticCall(c, member, None) => {
                let class = self.cclass(c, line, "class")?;
                let method = match member {
                    MemberName::Ident(m) => ZStr::from_slice(m),
                    MemberName::Expr(x) => match Self::literal_value(x) {
                        Some(Zval::Str(s)) => s,
                        Some(_) => return err("Illegal method name", line),
                        None => {
                            return err(
                                "Cannot use dynamic method name in constant expression",
                                line,
                            );
                        }
                    },
                };
                CExpr::StaticMethodRef {
                    class,
                    method,
                    line,
                }
            }
            _ => return err(INVALID, line),
        })
    }
}
