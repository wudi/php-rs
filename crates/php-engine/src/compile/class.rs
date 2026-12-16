//! Functions, closures, parameters/types, and class declarations.

use php_ast::{
    ArrowFn, Attribute, ClassDecl as AstClass, ClassKind, Closure, Expr, ExprKind, FuncDecl,
    HookBody, Member, Method, ModifierError, Modifiers, NameKind, Param, PropertyHook, Stmt,
    StmtKind, Type,
};

use super::expr::{BIND_IMPLICIT, BIND_REF};
use super::walk;
use super::{
    CResult, CaseDecl, ClassCtx, ClassDecl, ClassDeclRef, Compiler, ConstDecl, FnCtx, FnKind,
    LoopVar, PropDecl, SEEN_CLASS, SEEN_FUNCTION, TraitRule, err, throw_err,
};
use crate::builtins::reflection::{target, target_names};
use crate::class::cflags;
use crate::constexpr::CExpr;
use crate::func::{AttrDecl, Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::opcode::{OpArrayRef, Opcode, Operand};
use crate::owned_vec::OwnedVec;
use crate::types::{TypeClass, TypeDecl, mask};
use crate::zval::{ZStr, Zval};

const BUILTIN_TYPES: &[(&str, u32)] = &[
    ("int", mask::LONG),
    ("float", mask::DOUBLE),
    ("string", mask::STRING),
    ("bool", mask::BOOL),
    ("false", mask::FALSE),
    ("true", mask::TRUE),
    ("null", mask::NULL),
    ("array", mask::ARRAY),
    ("object", mask::OBJECT),
    ("callable", mask::CALLABLE),
    ("iterable", mask::ITERABLE | mask::ARRAY),
    ("mixed", mask::MIXED | mask::ANY),
    ("resource", mask::RESOURCE),
    ("void", mask::VOID),
    ("never", mask::NEVER),
];

/// Class declarations intern literal strings, including concatenations
/// resolved entirely at compile time. A deferred operand keeps the AST.
fn class_literal_string(expr: &CExpr) -> Option<ZStr> {
    fn append(expr: &CExpr, bytes: &mut Vec<u8>) -> Option<()> {
        match expr {
            CExpr::Lit(Zval::Str(s)) => bytes.extend_from_slice(s),
            CExpr::Binary(php_ast::BinOp::Concat, left, right, _) => {
                append(left, bytes)?;
                append(right, bytes)?;
            }
            _ => return None,
        }
        Some(())
    }

    match expr {
        CExpr::Lit(Zval::Str(s)) => Some(ZStr::interned(s.rc())),
        CExpr::Binary(php_ast::BinOp::Concat, ..) => {
            let mut bytes = Vec::new();
            append(expr, &mut bytes)?;
            Some(ZStr::interned(crate::zval::StringHandle::new(bytes)))
        }
        _ => None,
    }
}

/// `TYPE_FULL_MASK(t) & want_mask`: does a declared type include every
/// value the magic method requires? (`iterable` is Traversable|array, and a
/// class name never sets a mask bit, so it fails a scalar requirement.)
fn type_accepts(t: &TypeDecl, want: &TypeDecl) -> bool {
    let mut mask = t.mask;
    if mask & mask::ITERABLE != 0 {
        mask |= mask::ARRAY | mask::OBJECT;
    }
    if mask & mask::MIXED != 0 {
        mask |= mask::ANY;
    }
    mask & want.mask == want.mask
}

/// Raise the `CompileError` PHP throws from `modifier_list_to_flags`
/// while the member is parsed. It comes before every other check in the
/// member's own compile function.
fn check_modifiers(m: &Modifiers) -> CResult<()> {
    let Some(e) = m.err else { return Ok(()) };
    let msg = match e {
        ModifierError::WrongTarget(m, t) => format!("Cannot use the {m} modifier on a {t}"),
        ModifierError::Duplicate(m) => format!("Multiple {m} modifiers are not allowed"),
        ModifierError::Access => "Multiple access type modifiers are not allowed".to_string(),
        ModifierError::FinalAbstract(t) => {
            format!("Cannot use the final modifier on an abstract {t}")
        }
        ModifierError::FinalAbstractClass => {
            "Cannot use the final modifier on an abstract class".to_string()
        }
        ModifierError::AnonClass(m) => {
            format!("Cannot use the {m} modifier on an anonymous class")
        }
    };
    throw_err(msg, m.err_line)
}

fn modifiers_to_flags(m: &Modifiers) -> u32 {
    let mut f = 0;
    if m.public {
        f |= acc::PUBLIC;
    }
    if m.protected {
        f |= acc::PROTECTED;
    }
    if m.private {
        f |= acc::PRIVATE;
    }
    if m.public_set {
        f |= acc::PUBLIC_SET;
    }
    if m.protected_set {
        f |= acc::PROTECTED_SET;
    }
    if m.private_set {
        f |= acc::PRIVATE_SET;
    }
    if m.is_static {
        f |= acc::STATIC;
    }
    if m.is_abstract {
        f |= acc::ABSTRACT;
    }
    if m.is_final {
        f |= acc::FINAL;
    }
    if m.readonly {
        f |= acc::READONLY;
    }
    f
}

/// `promotion_flags` (compile_params): also `final`.
fn has_ppp(m: &Modifiers) -> bool {
    m.public
        || m.protected
        || m.private
        || m.public_set
        || m.protected_set
        || m.private_set
        || m.readonly
        || m.is_final
}

/// `declare_typed_property` flag fixups: a public readonly property
/// without explicit set visibility is implicitly `protected(set)`; redundant
/// set visibility is dropped; `private(set)` implies `final`.
fn finalize_prop_flags(mut flags: u32) -> u32 {
    const SET: u32 = acc::PPP_SET_MASK;
    if flags & (acc::PUBLIC | acc::READONLY | SET) == (acc::PUBLIC | acc::READONLY) {
        flags |= acc::PROTECTED_SET;
    } else if flags & SET != 0 {
        if (flags & (acc::PUBLIC | acc::PUBLIC_SET)) == (acc::PUBLIC | acc::PUBLIC_SET)
            || (flags & (acc::PROTECTED | acc::PROTECTED_SET))
                == (acc::PROTECTED | acc::PROTECTED_SET)
            || (flags & (acc::PRIVATE | acc::PRIVATE_SET)) == (acc::PRIVATE | acc::PRIVATE_SET)
        {
            flags &= !SET;
        }
        if flags & acc::PRIVATE_SET != 0 {
            flags |= acc::FINAL;
        }
    }
    flags
}

/// `declare_typed_property`: an explicit set visibility needs a type and
/// may not widen the get visibility. Runs on the flags before
/// `finalize_prop_flags` drops redundant set bits.
fn check_set_visibility(flags: u32, typed: bool, cn: &str, pname: &str, line: u32) -> CResult<()> {
    if flags & acc::PPP_SET_MASK == 0 {
        return Ok(());
    }
    if !typed {
        return err(
            format!("Property with asymmetric visibility {cn}::${pname} must have type"),
            line,
        );
    }
    let rank = |f: u32| {
        if f & acc::PUBLIC != 0 {
            0
        } else if f & acc::PROTECTED != 0 {
            1
        } else {
            2
        }
    };
    let set_rank = |f: u32| {
        if f & acc::PUBLIC_SET != 0 {
            0
        } else if f & acc::PROTECTED_SET != 0 {
            1
        } else {
            2
        }
    };
    if rank(flags) > set_rank(flags) {
        return err(
            format!("Visibility of property {cn}::${pname} must not be weaker than set visibility"),
            line,
        );
    }
    Ok(())
}

/// `property_is_virtual`: interface properties are always virtual; a
/// hooked property is virtual when no hook touches `$this->name` (a
/// `parent::$name::get()`/`set()` call reaches the parent's backing store,
/// but PHP only counts the `$this->name` form, so we match that).
fn prop_is_virtual(kind: ClassKind, name: &[u8], hooks: Option<&[PropertyHook]>) -> bool {
    if kind == ClassKind::Interface {
        return true;
    }
    let Some(hooks) = hooks else {
        return false;
    };
    !hooks.iter().any(|h| {
        // `set => expr;` assigns to the backing store
        if h.name.eq_ignore_ascii_case(b"set") && matches!(h.body, HookBody::Short(_)) {
            return true;
        }
        let mut uses = false;
        let mut check = |e: &Expr| {
            if let ExprKind::Prop(obj, php_ast::MemberName::Ident(n)) = &e.kind
                && let ExprKind::Var(v) = &obj.kind
                && v.as_slice() == b"this"
                && n.as_slice() == name
            {
                uses = true;
            }
            !uses
        };
        match &h.body {
            HookBody::Block(body) => walk::visit_stmts(body, &mut check),
            HookBody::Short(e) => walk::visit_expr(e, &mut check),
            HookBody::None => {}
        }
        uses
    })
}

/// A hook body calls `parent::$prop::get()/set()` on the same property: that
/// reaches the parent's backing store, which is `should_call_hook`'s
/// signal that the property has one (`declare_...` keeps it backed).
impl<'e> Compiler<'e> {
    // ---- types ---------------------------------------------------------------------------

    pub(crate) fn compile_type(
        &mut self,
        t: &Type,
        force_null: bool,
        line: u32,
    ) -> CResult<(TypeDecl, bool)> {
        let mut forced = false;
        let (mut td, marked_nullable) = match t {
            Type::Nullable(inner) => (self.compile_type_inner(inner, line)?, true),
            other => (self.compile_type_inner(other, line)?, false),
        };
        let m = td.mask;
        if td.is_mixed() && marked_nullable {
            return err(
                "Type mixed cannot be marked as nullable since mixed already includes null",
                line,
            );
        }
        if m & mask::NULL != 0 && marked_nullable {
            return err("null cannot be marked as nullable", line);
        }
        if force_null && !marked_nullable && m & mask::NULL == 0 && !td.is_mixed() {
            forced = true;
        }
        if (marked_nullable || force_null) && !td.is_mixed() {
            td.mask |= mask::NULL;
        }
        let m = td.mask;
        if m & mask::VOID != 0 && (!td.classes.is_empty() || m != mask::VOID) {
            return err("Void can only be used as a standalone type", line);
        }
        if m & mask::NEVER != 0 && (!td.classes.is_empty() || m != mask::NEVER) {
            return err("never can only be used as a standalone type", line);
        }
        Ok((td, forced))
    }

    fn compile_type_inner(&mut self, t: &Type, line: u32) -> CResult<TypeDecl> {
        match t {
            Type::Named(_) => self.compile_single_type(t, line),
            Type::Nullable(inner) => {
                let mut td = self.compile_type_inner(inner, line)?;
                td.mask |= mask::NULL;
                Ok(td)
            }
            Type::Union(parts) => {
                let mut td = TypeDecl::default();
                // PHP's `has_only_iterable_class`: the Traversable|array alias
                // does not count against `object|...`
                let mut only_iterable = true;
                for p in parts {
                    if let Type::Intersection(_) = p {
                        only_iterable = false;
                        let it = self.compile_type_inner(p, line)?;
                        let TypeClass::Inter(new_names) = &it.classes[0] else {
                            unreachable!()
                        };
                        let text = |names: &[ZStr]| {
                            names
                                .iter()
                                .map(|n| n.to_string_lossy())
                                .collect::<Vec<_>>()
                                .join("&")
                        };
                        for existing in &td.classes {
                            match existing {
                                TypeClass::Name(name)
                                    if new_names.iter().any(|n| n.eq_ignore_ascii_case(name)) =>
                                {
                                    return err(
                                        format!(
                                            "Type {} is redundant as it is more restrictive than type {}",
                                            text(new_names),
                                            name.to_string_lossy()
                                        ),
                                        line,
                                    );
                                }
                                TypeClass::Inter(old_names) => {
                                    let new_contains_old = old_names.iter().all(|old| {
                                        new_names.iter().any(|new| new.eq_ignore_ascii_case(old))
                                    });
                                    let old_contains_new = new_names.iter().all(|new| {
                                        old_names.iter().any(|old| old.eq_ignore_ascii_case(new))
                                    });
                                    if new_contains_old && old_contains_new {
                                        return err(
                                            format!(
                                                "Type {} is redundant with type {}",
                                                text(new_names),
                                                text(old_names)
                                            ),
                                            line,
                                        );
                                    }
                                    if new_contains_old {
                                        return err(
                                            format!(
                                                "Type {} is redundant as it is more restrictive than type {}",
                                                text(new_names),
                                                text(old_names)
                                            ),
                                            line,
                                        );
                                    }
                                    if old_contains_new {
                                        return err(
                                            format!(
                                                "Type {} is redundant as it is more restrictive than type {}",
                                                text(old_names),
                                                text(new_names)
                                            ),
                                            line,
                                        );
                                    }
                                }
                                TypeClass::Name(_) => {}
                            }
                        }
                        td.classes.extend(it.classes);
                        continue;
                    }
                    let st = self.compile_single_type(p, line)?;
                    if st.is_mixed() {
                        return err("Type mixed can only be used as a standalone type", line);
                    }
                    // `iterable` inside a union is the Traversable|array alias:
                    // PHP drops the BC bit and stores the Traversable name
                    let mut st = st;
                    if st.mask & mask::ITERABLE != 0 {
                        st.mask &= !mask::ITERABLE;
                        st.classes
                            .insert(0, TypeClass::Name(ZStr::from_slice(b"Traversable")));
                    } else if !st.classes.is_empty() {
                        only_iterable = false;
                    }
                    let overlap = td.mask & st.mask & !mask::ITERABLE;
                    if overlap != 0 || (td.mask & st.mask & mask::ITERABLE != 0) {
                        let o = TypeDecl::simple(if overlap != 0 {
                            overlap
                        } else {
                            mask::ITERABLE | mask::ARRAY
                        });
                        return err(
                            format!("Duplicate type {} is redundant", o.to_string_plain()),
                            line,
                        );
                    }
                    if (td.mask & mask::TRUE != 0 && st.mask == mask::FALSE)
                        || (td.mask & mask::FALSE != 0 && st.mask == mask::TRUE)
                    {
                        return err(
                            "Type contains both true and false, bool must be used instead",
                            line,
                        );
                    }
                    for c in &st.classes {
                        if let TypeClass::Name(n) = c {
                            if let Some(TypeClass::Inter(names)) =
                                td.classes.iter().find(|existing| {
                                    matches!(
                                        existing,
                                        TypeClass::Inter(names)
                                            if names.iter().any(|x| x.eq_ignore_ascii_case(n))
                                    )
                                })
                            {
                                return err(
                                    format!(
                                        "Type {} is redundant as it is more restrictive than type {}",
                                        names
                                            .iter()
                                            .map(|x| x.to_string_lossy())
                                            .collect::<Vec<_>>()
                                            .join("&"),
                                        n.to_string_lossy()
                                    ),
                                    line,
                                );
                            }
                            if td.classes.iter().any(
                                |x| matches!(x, TypeClass::Name(y) if y.eq_ignore_ascii_case(n)),
                            ) {
                                return err(
                                    format!("Duplicate type {} is redundant", n.to_string_lossy()),
                                    line,
                                );
                            }
                        }
                    }
                    td.mask |= st.mask;
                    td.classes.extend(st.classes);
                }
                if td.mask & mask::OBJECT != 0
                    && ((!only_iterable && !td.classes.is_empty()) || td.mask & mask::STATIC != 0)
                {
                    return err(
                        format!(
                            "Type {} contains both object and a class type, which is redundant",
                            td.to_string_plain()
                        ),
                        line,
                    );
                }
                Ok(td)
            }
            Type::Intersection(parts) => {
                let mut names = Vec::new();
                for p in parts {
                    let st = self.compile_single_type(p, line)?;
                    if st.mask != 0 || st.classes.len() != 1 {
                        return err(
                            format!(
                                "Type {} cannot be part of an intersection type",
                                st.to_string_plain()
                            ),
                            line,
                        );
                    }
                    if let TypeClass::Name(n) = &st.classes[0] {
                        // `compile_type`: self/parent are allowed once
                        // the class is known at compile time, which is why
                        // compile_single_type may already have replaced the
                        // name with the real class; only an unresolved one is
                        // rejected, and `static` never is a class type
                        if let Type::Named(nm) = p
                            && (n.eq_ignore_ascii_case(b"self")
                                || n.eq_ignore_ascii_case(b"parent")
                                || nm.text.eq_ignore_ascii_case(b"static"))
                        {
                            return err(
                                format!(
                                    "Type {} cannot be part of an intersection type",
                                    String::from_utf8_lossy(&nm.text)
                                ),
                                line,
                            );
                        }
                        if names.iter().any(|x: &ZStr| x.eq_ignore_ascii_case(n)) {
                            return err(
                                format!("Duplicate type {} is redundant", n.to_string_lossy()),
                                line,
                            );
                        }
                        names.push(n.clone());
                    }
                }
                Ok(TypeDecl {
                    mask: 0,
                    classes: vec![TypeClass::Inter(names)],
                })
            }
        }
    }

    fn compile_single_type(&mut self, t: &Type, line: u32) -> CResult<TypeDecl> {
        let Type::Named(n) = t else {
            return self.compile_type_inner(t, line);
        };
        let lc = n.text.to_ascii_lowercase();
        // `compile_single_typename`: builtin names (including `static`,
        // GH-23768) are looked up first, whatever the name's kind, and only
        // reject the non-unqualified form. `resource` is in BUILTIN_TYPES for
        // other checks but is not a real typename — PHP emits the
        // confusable-type warning instead.
        if lc.as_slice() == b"static" {
            if n.kind != NameKind::Unqualified {
                return err("Type declaration 'static' must be unqualified", line);
            }
            if self.class_ctx.is_empty() && !self.in_closure() {
                return err("Cannot use \"static\" when no class scope is active", line);
            }
            return Ok(TypeDecl::simple(mask::STATIC));
        }
        if let Some((_, m)) = BUILTIN_TYPES
            .iter()
            .find(|(b, _)| *b != "resource" && b.as_bytes() == lc.as_slice())
        {
            if n.kind != NameKind::Unqualified {
                return err(
                    format!(
                        "Type declaration '{}' must be unqualified",
                        String::from_utf8_lossy(&lc)
                    ),
                    line,
                );
            }
            return Ok(TypeDecl::simple(*m));
        }
        if n.kind == NameKind::Relative && (lc.as_slice() == b"self" || lc.as_slice() == b"parent")
        {
            // `ensure_valid_class_fetch_type` answers first: the compiler
            // stops at an earlier line than a later, unrelated error would.
            if self.class_ctx.is_empty() && !self.in_closure() {
                return err(
                    format!(
                        "Cannot use \"{}\" when no class scope is active",
                        String::from_utf8_lossy(&lc)
                    ),
                    line,
                );
            }
        }
        if n.kind == NameKind::Unqualified && !n.text.contains(&b'\\') {
            // `is_confusable_type`: a near-miss builtin spelling names a
            // class instead, with a warning (the comparison is case-sensitive)
            const CONFUSABLE: &[(&[u8], Option<&str>)] = &[
                (b"boolean", Some("bool")),
                (b"integer", Some("int")),
                (b"double", Some("float")),
                (b"resource", None),
            ];
            if let Some((_, correct)) = CONFUSABLE
                .iter()
                .find(|(name, _)| *name == n.text.as_slice())
                // `is_not_imported`: a `use` under the same name makes the
                // spelling an ordinary class reference, so no warning
                .filter(|(name, _)| {
                    !self
                        .use_class
                        .contains_key(name.to_ascii_lowercase().as_slice())
                })
            {
                let shown = String::from_utf8_lossy(&n.text).into_owned();
                // `is_not_imported` / the namespaced spelling advice
                let ns = self.ns.clone().unwrap_or_default();
                let (written, extra) = if ns.is_empty() {
                    (shown.clone(), "")
                } else {
                    (
                        format!("{}\\{shown}", ns.to_string_lossy()),
                        " or import the class with \"use\"",
                    )
                };
                let msg = match correct {
                    Some(c) => format!(
                        "\"{shown}\" will be interpreted as a class name. Did you mean \"{c}\"? \
                         Write \"\\{written}\"{extra} to suppress this warning"
                    ),
                    None => format!(
                        "\"{shown}\" is not a supported builtin type and will be interpreted \
                         as a class name. Write \"\\{written}\"{extra} to suppress this warning"
                    ),
                };
                self.compile_warning(crate::vm::E::WARNING, msg, line);
                return Ok(TypeDecl {
                    mask: 0,
                    classes: vec![TypeClass::Name(ZStr::from_slice(&n.text))],
                });
            }
            if lc == b"self" || lc == b"parent" {
                if self.class_ctx.is_empty() {
                    if !self.in_closure() {
                        return err(
                            format!(
                                "Cannot use \"{}\" when no class scope is active",
                                String::from_utf8_lossy(&lc)
                            ),
                            line,
                        );
                    }
                    return Ok(TypeDecl {
                        mask: 0,
                        classes: vec![TypeClass::Name(ZStr::new(lc))],
                    });
                }
                let c = self.class_ctx.last().unwrap();
                if lc == b"parent" && !c.has_parent && !c.is_trait {
                    return err(
                        "Cannot use \"parent\" when current class scope has no parent",
                        line,
                    );
                }
                // substituted at compile time when the scope is known
                if !c.is_trait && !c.name.starts_with(b"class@anonymous") && !c.name.contains(&0) {
                    if lc == b"self" {
                        return Ok(TypeDecl {
                            mask: 0,
                            classes: vec![TypeClass::Name(c.name.clone())],
                        });
                    }
                    if let Some(p) = self.cur_parent_name.clone() {
                        return Ok(TypeDecl {
                            mask: 0,
                            classes: vec![TypeClass::Name(p)],
                        });
                    }
                }
                return Ok(TypeDecl {
                    mask: 0,
                    classes: vec![TypeClass::Name(ZStr::new(lc))],
                });
            }
        }
        // `resolve_class_name`: a fully qualified special name is always
        // invalid, before any namespace is prepended.
        if n.kind == NameKind::FullyQualified
            && (lc.as_slice() == b"self"
                || lc.as_slice() == b"parent"
                || lc.as_slice() == b"static")
        {
            return err(
                format!(
                    "'\\{}' is an invalid class name",
                    String::from_utf8_lossy(&lc)
                ),
                line,
            );
        }
        let name = self.resolve_class_name(n, line)?;
        // `assert_valid_class_name`: tests the unqualified tail.
        let lcn = name.to_ascii_lowercase();
        let tail = lcn.rsplit(|&c| c == b'\\').next().unwrap_or(&lcn);
        if [
            "bool", "false", "float", "int", "null", "parent", "self", "static", "string", "true",
            "void", "never", "iterable", "object", "mixed",
        ]
        .iter()
        .any(|r| r.as_bytes() == tail)
        {
            return err(
                format!(
                    "Cannot use \"{}\" as a type name as it is reserved",
                    String::from_utf8_lossy(&n.text)
                ),
                line,
            );
        }
        Ok(TypeDecl {
            mask: 0,
            classes: vec![TypeClass::Name(name)],
        })
    }

    fn in_closure(&self) -> bool {
        self.fns
            .iter()
            .any(|f| matches!(f.kind, FnKind::Closure | FnKind::Arrow))
    }

    // ---- attributes ------------------------------------------------------------------------

    /// `compile_attributes` for `target` (`ATTRIBUTE_TARGET_*`).
    pub(crate) fn compile_attrs(
        &mut self,
        attrs: &[Attribute],
        target: u32,
        line: u32,
    ) -> CResult<Vec<AttrDecl>> {
        let mut v = self.compile_attr_list(attrs)?;
        self.validate_attrs(&mut v, target, 0, None, line)?;
        Ok(v)
    }

    /// The validation loop of `compile_attributes`: target, repetition,
    /// then the internal attribute's validator. `promoted` drops internal
    /// attributes that only apply to the other half of a promoted parameter;
    /// `class` is the class (name, cflags) a class-level list belongs to.
    pub(crate) fn validate_attrs(
        &mut self,
        attrs: &mut Vec<AttrDecl>,
        target: u32,
        promoted: u32,
        class: Option<(&ZStr, u32)>,
        line: u32,
    ) -> CResult<()> {
        attrs.retain(|a| match internal_attr_flags(&a.name) {
            Some(f) => target & f != 0 || promoted & f == 0,
            None => true,
        });
        let delayed = attrs
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(b"DelayedTargetValidation"));
        for i in 0..attrs.len() {
            let Some(flags) = internal_attr_flags(&attrs[i].name) else {
                continue;
            };
            let name = attrs[i].name.to_string_lossy();
            let valid_target = target & flags != 0;
            if !valid_target && !delayed {
                return err(
                    format!(
                        "Attribute \"{name}\" cannot target {} (allowed targets: {})",
                        target_names(target),
                        target_names(flags)
                    ),
                    line,
                );
            }
            if attrs
                .iter()
                .filter(|a| a.name.eq_ignore_ascii_case(&attrs[i].name))
                .count()
                > 1
            {
                return err(format!("Attribute \"{name}\" must not be repeated"), line);
            }
            if !valid_target {
                continue;
            }
            if let Some(msg) = self.attr_validator(&attrs[i].name, target, class) {
                if !delayed {
                    return err(msg, line);
                }
                attrs[i].validation_error = Some(ZStr::from(msg.as_str()));
            }
        }
        Ok(())
    }

    /// The `validator` of each internal attribute (attributes.c).
    fn attr_validator(
        &self,
        name: &ZStr,
        target: u32,
        class: Option<(&ZStr, u32)>,
    ) -> Option<String> {
        let lc = name.to_ascii_lowercase();
        let (cname, cf) = class.map(|(n, f)| (n.c_str(), f)).unwrap_or_default();
        let kind = if cf & cflags::TRAIT != 0 {
            "trait"
        } else if cf & cflags::INTERFACE != 0 {
            "interface"
        } else if cf & cflags::ENUM != 0 {
            "enum"
        } else {
            "class"
        };
        match lc.as_bytes() {
            b"attribute" => {
                let what = if cf & (cflags::TRAIT | cflags::INTERFACE | cflags::ENUM) != 0 {
                    kind
                } else if cf & cflags::ABSTRACT != 0 {
                    "abstract class"
                } else {
                    return None;
                };
                Some(format!("Cannot apply #[\\Attribute] to {what} {cname}"))
            }
            b"allowdynamicproperties" => {
                let what = if cf & (cflags::TRAIT | cflags::INTERFACE) != 0 {
                    kind
                } else if cf & cflags::READONLY != 0 {
                    "readonly class"
                } else if cf & cflags::ENUM != 0 {
                    "enum"
                } else {
                    return None;
                };
                Some(format!(
                    "Cannot apply #[\\AllowDynamicProperties] to {what} {cname}"
                ))
            }
            b"deprecated" if target == target::CLASS && cf & cflags::TRAIT == 0 => {
                Some(format!("Cannot apply #[\\Deprecated] to {kind} {cname}"))
            }
            b"nodiscard" if self.cur_hook_prop.is_some() => {
                Some("#[\\NoDiscard] is not supported for property hooks".to_string())
            }
            _ => None,
        }
    }

    fn compile_attr_list(&mut self, attrs: &[Attribute]) -> CResult<Vec<AttrDecl>> {
        let strict = self.strict_types;
        let mut out = Vec::new();
        for a in attrs {
            // `compile_attributes`: AST_CALLABLE_CONVERT as args
            if a.fcc {
                return err("Cannot create Closure as attribute argument", self.line);
            }
            let name = self.resolve_class_name(&a.name, self.line)?;
            let mut args = Vec::new();
            let mut seen_named = false;
            for arg in &a.args {
                if arg.unpack {
                    return err("Cannot use unpacking in attribute argument list", self.line);
                }
                let n = arg.name.as_ref().map(|n| ZStr::from_slice(n));
                if let Some(name) = &n {
                    if args
                        .iter()
                        .any(|(x, _): &(Option<ZStr>, CExpr)| x.as_ref() == Some(name))
                    {
                        return err(
                            format!("Duplicate named parameter ${}", name.to_string_lossy()),
                            self.line,
                        );
                    }
                    seen_named = true;
                } else if seen_named {
                    return err(
                        "Cannot use positional argument after named argument",
                        self.line,
                    );
                }
                // errors are reported on the declaration's line
                let line = self.line;
                let v = self
                    .compile_const_expr_ex(&arg.value, true)
                    .map_err(|mut e| {
                        e.line = line;
                        e
                    })?;
                args.push((n, v));
            }
            out.push(AttrDecl {
                name,
                args,
                line: a.line,
                strict_types: strict,
                validation_error: None,
            });
        }
        Ok(out)
    }

    // ---- functions -------------------------------------------------------------------------

    /// Compile params into RECV ops and arginfo (`compile_params`).
    fn compile_params(
        &mut self,
        params: &[Param],
        func_name: &str,
        is_ctor: bool,
        promoted_out: &mut Vec<PropDecl>,
        class_name: Option<&ZStr>,
    ) -> CResult<(Vec<ParamInfo>, u32, bool)> {
        let mut infos = Vec::new();
        let mut required = 0u32;
        let mut variadic = false;
        let last_required = params
            .iter()
            .rposition(|p| p.default.is_none() && !p.variadic);
        for (i, p) in params.iter().enumerate() {
            let line = self.line;
            if walk::is_auto_global(&p.name) {
                return err(
                    format!(
                        "Cannot re-assign auto-global variable {}",
                        String::from_utf8_lossy(&p.name)
                    ),
                    line,
                );
            }
            if p.name == b"this" {
                return err("Cannot use $this as parameter", line);
            }
            if p.name == b"http_response_header" {
                self.cur().has_assigned_to_http_response_header = true;
            }
            let cv = self.lookup_cv(&p.name);
            if cv as usize != i {
                return err(
                    format!(
                        "Redefinition of parameter ${}",
                        String::from_utf8_lossy(&p.name)
                    ),
                    line,
                );
            }
            if variadic {
                return err("Only the last parameter can be variadic", line);
            }
            check_modifiers(&p.modifiers)?;
            let promoted = has_ppp(&p.modifiers) || p.hooks.is_some();
            let mut default_node: Option<CExpr> = None;
            if p.variadic {
                variadic = true;
                if p.default.is_some() {
                    return err("Variadic parameter cannot have a default value", line);
                }
            } else if let Some(d) = &p.default {
                default_node = Some(self.compile_const_expr_ex(d, true)?);
            } else {
                required = i as u32 + 1;
            }
            let raw_attrs = self.compile_attr_list(&p.attrs)?;
            let mut attrs = raw_attrs.clone();
            let promoted_tgt = if promoted { target::PROPERTY } else { 0 };
            self.validate_attrs(&mut attrs, target::PARAMETER, promoted_tgt, None, p.line)?;
            let mut ty = None;
            let mut forced = false;
            if let Some(t) = &p.ty {
                let default_is_null = matches!(&default_node, Some(CExpr::Lit(Zval::Null)));
                let force_nullable = default_is_null && !promoted;
                let (td, f) = self.compile_type(t, force_nullable, line)?;
                forced = f;
                if f {
                    self.compile_warning(
                        8192,
                        format!(
                            "{}(): Implicitly marking parameter ${} as nullable is deprecated, the explicit nullable type must be used instead",
                            func_name,
                            String::from_utf8_lossy(&p.name)
                        ),
                        p.line,
                    );
                }
                if td.is_void() {
                    return err("void cannot be used as a parameter type", line);
                }
                if td.is_never() {
                    return err("never cannot be used as a parameter type", line);
                }
                if let Some(CExpr::Lit(Zval::Long(l))) = &default_node
                    && td.mask & mask::DOUBLE != 0
                    && td.mask & mask::LONG == 0
                    && !td.is_mixed()
                {
                    default_node = Some(CExpr::Lit(Zval::Double(*l as f64)));
                }
                if let Some(CExpr::Lit(v)) = &default_node
                    && !force_nullable
                    && !default_valid_for(&td, v)
                {
                    return err(
                        format!(
                            "Cannot use {} as default value for parameter ${} of type {}",
                            lit_type_name(v),
                            String::from_utf8_lossy(&p.name),
                            td.to_string_plain()
                        ),
                        line,
                    );
                }
                ty = Some(td);
            }
            if let (Some(lr), Some(_)) = (last_required, &default_node)
                && i < lr
            {
                if !forced {
                    let req = String::from_utf8_lossy(&params[lr].name).into_owned();
                    self.compile_warning(
                            8192,
                            format!(
                                "{}(): Optional parameter ${} declared before required parameter ${} is implicitly treated as a required parameter",
                                func_name,
                                String::from_utf8_lossy(&p.name),
                                req
                            ),
                            p.line,
                        );
                }
                default_node = None;
                required = i as u32 + 1;
                required = required.max(lr as u32 + 1);
            }
            // RECV ops
            let argno = self.lit(Zval::Long(i as i64 + 1));
            if p.variadic {
                self.emit(
                    Opcode::RecvVariadic,
                    argno,
                    Operand::Unused,
                    Operand::Cv(cv),
                );
            } else if let Some(d) = &default_node {
                match d {
                    CExpr::Lit(v) => {
                        let l = self.lit(v.clone());
                        self.emit(Opcode::RecvInit, argno, l, Operand::Cv(cv));
                    }
                    other => {
                        let idx = self.add_cexpr(other.clone());
                        self.emit_ext(
                            Opcode::RecvInit,
                            argno,
                            Operand::Unused,
                            Operand::Cv(cv),
                            idx + 1,
                        );
                    }
                }
            } else {
                self.emit(Opcode::Recv, argno, Operand::Unused, Operand::Cv(cv));
            }
            let mut promoted_flags = 0;
            if promoted {
                if !is_ctor {
                    return err(
                        "Cannot declare promoted property outside a constructor",
                        line,
                    );
                }
                if self.cur_method_abstract || self.class_ctx.last().is_some_and(|c| c.is_interface)
                {
                    return err(
                        "Cannot declare promoted property in an abstract constructor",
                        line,
                    );
                }
                if p.variadic {
                    return err("Cannot declare variadic promoted property", line);
                }
                let cname = class_name.cloned().unwrap_or_default();
                if promoted_out
                    .iter()
                    .any(|x| x.name.as_bytes() == p.name.as_slice())
                    || self
                        .cur_class_props
                        .iter()
                        .any(|x| x.as_bytes() == p.name.as_slice())
                {
                    return err(
                        format!(
                            "Cannot redeclare {}::${}",
                            cname.to_string_lossy(),
                            String::from_utf8_lossy(&p.name)
                        ),
                        line,
                    );
                }
                let mut flags = modifiers_to_flags(&p.modifiers) | acc::PROMOTED;
                if flags & acc::PPP_MASK == 0 {
                    flags |= acc::PUBLIC;
                }
                if self.cur_class_readonly {
                    flags |= acc::READONLY;
                }
                let pty = match &p.ty {
                    Some(t) => Some(self.compile_type(t, false, line)?.0),
                    None => None,
                };
                check_set_visibility(
                    flags,
                    pty.is_some(),
                    &cname.to_string_lossy(),
                    &String::from_utf8_lossy(&p.name),
                    p.line,
                )?;
                flags = finalize_prop_flags(flags);
                if let Some(t) = &pty
                    && t.mask & mask::CALLABLE != 0
                {
                    return err(
                        format!(
                            "Property {}::${} cannot have type {}",
                            cname.to_string_lossy(),
                            String::from_utf8_lossy(&p.name),
                            t.to_string_plain()
                        ),
                        p.line,
                    );
                }
                if pty.is_none() && flags & acc::READONLY != 0 && p.hooks.is_none() {
                    return err(
                        format!(
                            "Readonly property {}::${} must have type",
                            cname.to_string_lossy(),
                            String::from_utf8_lossy(&p.name)
                        ),
                        p.line,
                    );
                }
                let default = if pty.is_some() || p.hooks.is_some() {
                    None
                } else {
                    Some(CExpr::Lit(Zval::Null))
                };
                let mut hooks = [None, None];
                if prop_is_virtual(ClassKind::Class, &p.name, p.hooks.as_deref()) {
                    flags |= acc::VIRTUAL;
                }
                if let Some(hs) = &p.hooks {
                    hooks = self.compile_hooks(
                        hs,
                        &ZStr::from_slice(&p.name),
                        pty.as_ref(),
                        &cname,
                        p.line,
                        flags,
                        false,
                    )?;
                    flags |= acc::HAS_HOOKS;
                }
                let mut prop_attrs = raw_attrs;
                self.validate_attrs(
                    &mut prop_attrs,
                    target::PROPERTY,
                    target::PARAMETER,
                    None,
                    p.line,
                )?;
                flags |= attrs_flags(&prop_attrs) & acc::OVERRIDE;
                promoted_flags = flags;
                promoted_out.push(PropDecl {
                    name: ZStr::from_slice(&p.name),
                    flags,
                    ty: pty,
                    default,
                    hooks,
                    attrs: prop_attrs,
                    doc: p.doc.as_ref().map(|d| ZStr::from_slice(d)),
                    line,
                });
            }
            infos.push(ParamInfo {
                name: ZStr::from_slice(&p.name),
                ty,
                by_ref: p.by_ref,
                variadic: p.variadic,
                default_text: p.default.as_ref().map(super::export::export_expr),
                default: default_node,
                attrs,
                promoted: promoted_flags,
                prefer_ref: false,
            });
        }
        // `$this->prop = $prop` for promoted parameters
        for (i, p) in params.iter().enumerate() {
            if infos[i].promoted == 0 {
                continue;
            }
            let n = self.lit_str(&p.name);
            self.emit_ext(
                Opcode::AssignObj,
                Operand::Unused,
                n,
                Operand::Unused,
                if p.by_ref { 1 } else { 0 },
            );
            self.emit(
                Opcode::OpData,
                Operand::Cv(i as u32),
                Operand::Unused,
                Operand::Unused,
            );
        }
        Ok((infos, required, variadic))
    }

    fn compile_return_type(
        &mut self,
        rt: Option<&Type>,
        by_ref: bool,
        fname: &str,
        line: u32,
    ) -> CResult<Option<TypeDecl>> {
        let Some(t) = rt else { return Ok(None) };
        let (td, _) = self.compile_type(t, false, line)?;
        if td.is_void() && by_ref {
            self.compile_warning(
                8192,
                format!("{fname}(): Returning by reference from a void function is deprecated"),
                line,
            );
        }
        Ok(Some(td))
    }

    /// Shared body for functions/methods/closures. Returns the Func.
    #[allow(clippy::too_many_arguments)]
    fn compile_function_body(
        &mut self,
        kind: FnKind,
        name: ZStr,
        display_name: String,
        params: &[Param],
        return_type: Option<&Type>,
        by_ref: bool,
        body: &[Stmt],
        line: u32,
        // line of the declaration's closing `}`; the implicit return is
        // reported there (CG(lineno) after the body). 0 = unknown.
        end_line: u32,
        is_ctor: bool,
        promoted_out: &mut Vec<PropDecl>,
        uses: &[(ZStr, bool)],
        arrow_body: Option<&Expr>,
        doc: Option<&[u8]>,
    ) -> CResult<Func> {
        let mut ctx = FnCtx::new(kind, name.clone(), line);
        ctx.returns_ref = by_ref;
        // `oparray_context_begin` starts a fresh hook context: a nested
        // closure inside a hook is no longer "in" the hook, so `__PROPERTY__`
        // and `parent::$prop::get()` have no property there. Only the hook
        // body itself (pending_hook) keeps the enclosing setting.
        let is_hook_body = self.pending_hook.is_some();
        let outer_hook_prop = if is_hook_body {
            self.cur_hook_prop.clone()
        } else {
            self.cur_hook_prop.take()
        };
        // a property hook compiles under its own property/hook kind context
        if let Some((prop, kind2)) = self.pending_hook.take() {
            ctx.active_prop = Some(prop);
            ctx.active_hook = Some(kind2);
        }
        ctx.is_generator = match arrow_body {
            Some(e) => walk::expr_contains_yield(e),
            None => walk::contains_yield(body),
        };
        self.fns.push(ctx);
        let r = (|| -> CResult<Func> {
            self.cur().loop_vars.push(LoopVar::Plain); // separator (RETURN)
            self.cur().loop_vars.pop();
            let class_name = self.current_class_name();
            let (params_info, required, variadic) = self.compile_params(
                params,
                &display_name,
                is_ctor,
                promoted_out,
                class_name.as_ref(),
            )?;
            let mut ret = self.compile_return_type(return_type, by_ref, &display_name, line)?;
            // compile_params' fallback_return_type: an untyped __toString
            // method is compiled as `: string`, so its returns are verified
            if ret.is_none()
                && kind == FnKind::Method
                && name.as_bytes().eq_ignore_ascii_case(b"__tostring")
            {
                ret = Some(TypeDecl::simple(mask::STRING));
            }
            if let Some(rt) = &ret {
                if self.cur().is_generator {
                    let ok = rt.is_mixed()
                        || rt.mask & (mask::OBJECT | mask::ITERABLE) != 0
                        || rt.classes.iter().any(|c| match c {
                            TypeClass::Name(n) => {
                                let l = n.to_ascii_lowercase();
                                matches!(l.as_bytes(), b"traversable" | b"iterator" | b"generator")
                            }
                            _ => false,
                        });
                    if !ok {
                        return err(
                            format!(
                                "Generator return type must be a supertype of Generator, {} given",
                                rt.to_string_plain()
                            ),
                            line,
                        );
                    }
                }
                self.cur().has_return_type = true;
                self.cur().return_type = Some(rt.clone());
            }
            if self.cur().is_generator {
                self.emit(
                    Opcode::GeneratorCreate,
                    Operand::Unused,
                    Operand::Unused,
                    Operand::Unused,
                );
            }
            // closure uses: bound via static slots
            for (i, (u, by_ref_use)) in uses.iter().enumerate() {
                let cv = self.lookup_cv(u);
                let idx = self.cur().statics.len() as u32;
                debug_assert_eq!(idx as usize, i);
                self.cur().statics.push(crate::opcode::StaticVarDecl {
                    name: u.clone(),
                    init: None,
                    bound: true,
                });
                let flags = if kind == FnKind::Arrow {
                    super::stmt::STATIC_BIND_IMPLICIT
                } else if *by_ref_use {
                    super::stmt::STATIC_BIND_REF
                } else {
                    0
                };
                self.emit_ext(
                    Opcode::BindStatic,
                    Operand::Cv(cv),
                    Operand::Unused,
                    Operand::Unused,
                    idx | flags,
                );
            }
            match arrow_body {
                Some(e) => {
                    self.line = e.line;
                    let v = if by_ref && Self::is_variable(e) {
                        self.compile_fetch_ref(e)?
                    } else {
                        self.compile_expr(e)?
                    };
                    let mut v = v;
                    let is_gen = self.cur().is_generator;
                    if self.cur().has_return_type && !is_gen {
                        let rt = self.cur().return_type.clone().unwrap();
                        if rt.is_void() {
                            // arrow fn with void type: value discarded
                        } else if !rt.is_mixed() {
                            let t = self.new_tmp();
                            self.emit(Opcode::VerifyReturnType, v, Operand::Unused, t);
                            v = t;
                        }
                    }
                    let code = if is_gen {
                        Opcode::GeneratorReturn
                    } else if by_ref {
                        Opcode::ReturnByRef
                    } else {
                        Opcode::Return
                    };
                    self.emit(code, v, Operand::Unused, Operand::Unused);
                }
                None => {
                    self.stmt_depth += 1;
                    let r = self.compile_stmts(body);
                    self.stmt_depth -= 1;
                    r?;
                    // implicit return; PHP emits it after the body, so it
                    // carries the closing brace's line (compile.c:2705)
                    let end_line = if end_line != 0 { end_line } else { self.line };
                    let f = self.cur();
                    // mixed is included: "none returned" is not null
                    // (compile.c:2705)
                    let needs_verify = f.has_return_type
                        && !f.is_generator
                        && f.return_type.as_ref().is_some_and(|t| !t.is_void());
                    if needs_verify {
                        // falls off the end: VERIFY_RETURN_TYPE with no value
                        self.line = end_line;
                        let t = self.new_tmp();
                        self.emit(
                            Opcode::VerifyReturnType,
                            Operand::Unused,
                            Operand::Unused,
                            t,
                        );
                    }
                    self.emit_return_null(end_line);
                }
            }
            let mut flags = 0;
            if by_ref {
                flags |= acc::RETURN_REFERENCE;
            }
            if variadic {
                flags |= acc::VARIADIC;
            }
            if self.cur().is_generator {
                flags |= acc::GENERATOR;
            }
            if ret.is_some() {
                flags |= acc::HAS_RETURN_TYPE;
            }
            Ok(Func {
                name: name.clone(),
                scope: None,
                flags,
                params: params_info,
                required,
                ret_type: ret,
                body: FuncBody::None,
                attrs: Vec::new(),
                doc: doc.map(ZStr::from_slice),
                line_start: line,
                line_end: self.line,
                trait_scope: None,
                hook: None,
                statics: Default::default(),
            })
        })();
        let ctx = self.fns.pop().unwrap();
        // the enclosing hook context resumes after the nested op_array
        self.cur_hook_prop = outer_hook_prop;
        let mut f = r?;
        let oa = self.finish_op_array(ctx)?;
        f.line_end = oa.line_end;
        f.body = FuncBody::User(OpArrayRef::new(oa));
        Ok(f)
    }

    pub(crate) fn compile_func_decl(
        &mut self,
        d: &FuncDecl,
        line: u32,
        _toplevel: bool,
    ) -> CResult<FuncRef> {
        let name = self.join_ns_pub(&d.name);
        let lc = d.name.to_ascii_lowercase();
        let full_lc = name.to_ascii_lowercase();
        if let Some(imported) = self.use_fn.get(&lc)
            && imported.to_ascii_lowercase() != full_lc
        {
            return err(
                format!(
                    "Cannot redeclare function {}() (previously declared as local import)",
                    name.to_string_lossy()
                ),
                line,
            );
        }
        if !self.env.is_stub() && d.name.eq_ignore_ascii_case(b"assert") {
            return err(
                "Defining a custom assert() function is not allowed, as the function has special semantics",
                line,
            );
        }
        self.register_seen_symbol(full_lc.as_bytes(), SEEN_FUNCTION);
        // free functions don't see the enclosing class scope
        let saved_classes = std::mem::take(&mut self.class_ctx);
        let saved_parent = self.cur_parent_name.take();
        let saved_owner = self.attr_owner.replace((FnKind::Function, name.clone()));
        let attrs = self.compile_attrs(&d.attrs, target::FUNCTION, line);
        self.attr_owner = saved_owner;
        let r = attrs.and_then(|attrs| {
            let mut promoted = Vec::new();
            let mut f = self.compile_function_body(
                FnKind::Function,
                name.clone(),
                name.to_string_lossy(),
                &d.params,
                d.return_type.as_ref(),
                d.by_ref,
                &d.body,
                line,
                d.end_line,
                false,
                &mut promoted,
                &[],
                None,
                d.doc.as_deref(),
            )?;
            f.line_end = d.end_line;
            f.flags |= attrs_flags(&attrs);
            f.attrs = attrs;
            self.check_nodiscard_return(&f, false)?;
            Ok(FuncRef::new(f))
        });
        self.class_ctx = saved_classes;
        self.cur_parent_name = saved_parent;
        r
    }

    /// The `{closure:...}` name for a closure declared here.
    fn closure_name(&self, line: u32) -> ZStr {
        // inside an attribute list the declaration's own op_array is active
        let owner = self.attr_owner.as_ref().map(|(k, n)| (*k, n.clone()));
        let (kind, fn_name) = match &owner {
            Some((k, n)) => (*k, n.clone()),
            None => {
                let parent = self.fns.last().unwrap();
                (parent.kind, parent.fn_name.clone())
            }
        };
        let s = match kind {
            FnKind::Main => format!("{{closure:{}:{}}}", self.filename.to_string_lossy(), line),
            FnKind::Closure | FnKind::Arrow => {
                format!("{{closure:{}:{}}}", fn_name.to_string_lossy(), line)
            }
            FnKind::Method => {
                let c = self
                    .class_ctx
                    .last()
                    .map(|c| c.name.to_string_lossy())
                    .unwrap_or_default();
                if c.is_empty() {
                    format!("{{closure:{}():{}}}", fn_name.to_string_lossy(), line)
                } else {
                    format!(
                        "{{closure:{}::{}():{}}}",
                        c,
                        fn_name.to_string_lossy(),
                        line
                    )
                }
            }
            FnKind::Function => format!("{{closure:{}():{}}}", fn_name.to_string_lossy(), line),
        };
        ZStr::from(s)
    }

    pub(crate) fn compile_closure_expr(&mut self, c: &Closure, line: u32) -> CResult<Operand> {
        let name = self.closure_name(line);
        // validate uses
        let mut uses: Vec<(ZStr, bool)> = Vec::new();
        for u in &c.uses {
            if u.name == b"this" {
                return err("Cannot use $this as lexical variable", line);
            }
            if walk::is_auto_global(&u.name) {
                return err(
                    "Cannot use auto-global as lexical variable".to_string(),
                    line,
                );
            }
            if uses.iter().any(|(n, _)| n.as_bytes() == u.name.as_slice()) {
                return err(
                    format!(
                        "Cannot use variable ${} twice",
                        String::from_utf8_lossy(&u.name)
                    ),
                    line,
                );
            }
            if c.params.iter().any(|p| p.name == u.name) {
                return err(
                    format!(
                        "Cannot use lexical variable ${} as a parameter name",
                        String::from_utf8_lossy(&u.name)
                    ),
                    line,
                );
            }
            uses.push((ZStr::from_slice(&u.name), u.by_ref));
        }
        self.attr_in_closure = true;
        let saved_owner = self.attr_owner.replace((FnKind::Closure, name.clone()));
        let attrs = self.compile_attrs(&c.attrs, target::FUNCTION, c.kw_line);
        self.attr_owner = saved_owner;
        self.attr_in_closure = false;
        let attrs = attrs?;
        let mut promoted = Vec::new();
        let mut f = self.compile_function_body(
            FnKind::Closure,
            name.clone(),
            name.to_string_lossy(),
            &c.params,
            c.return_type.as_ref(),
            c.by_ref,
            &c.body,
            line,
            c.end_line,
            false,
            &mut promoted,
            &uses,
            None,
            c.doc.as_deref(),
        )?;
        f.flags |= acc::CLOSURE | attrs_flags(&attrs);
        if c.is_static {
            f.flags |= acc::STATIC | acc::STATIC_CLOSURE;
        }
        f.attrs = attrs;
        self.check_nodiscard_return(&f, false)?;
        let fidx = {
            let fc = self.cur();
            fc.funcs.push(FuncRef::new(f));
            (fc.funcs.len() - 1) as u32
        };
        let t = self.new_tmp();
        self.line = line;
        self.emit_ext(
            Opcode::DeclareLambdaFunction,
            Operand::Unused,
            Operand::Unused,
            t,
            fidx,
        );
        for (i, (u, by_ref)) in uses.iter().enumerate() {
            let cv = self.lookup_cv(u);
            let flags = if *by_ref { BIND_REF } else { 0 };
            self.emit_ext(
                Opcode::BindLexical,
                t,
                Operand::Cv(cv),
                Operand::Unused,
                ((i as u32) << 2) | flags,
            );
        }
        Ok(t)
    }

    pub(crate) fn compile_arrow_fn(&mut self, a: &ArrowFn, line: u32) -> CResult<Operand> {
        let name = self.closure_name(line);
        let mut names = Vec::new();
        walk::arrow_fn_uses(&a.body, &mut names);
        names.retain(|n| !a.params.iter().any(|p| &p.name == n));
        let uses: Vec<(ZStr, bool)> = names.iter().map(|n| (ZStr::from_slice(n), false)).collect();
        self.attr_in_closure = true;
        let saved_owner = self.attr_owner.replace((FnKind::Arrow, name.clone()));
        let attrs = self.compile_attrs(&a.attrs, target::FUNCTION, a.kw_line);
        self.attr_owner = saved_owner;
        self.attr_in_closure = false;
        let attrs = attrs?;
        let mut promoted = Vec::new();
        let mut f = self.compile_function_body(
            FnKind::Arrow,
            name.clone(),
            name.to_string_lossy(),
            &a.params,
            a.return_type.as_ref(),
            a.by_ref,
            &[],
            line,
            0,
            false,
            &mut promoted,
            &uses,
            Some(&a.body),
            a.doc.as_deref(),
        )?;
        f.flags |= acc::CLOSURE | attrs_flags(&attrs);
        if a.is_static {
            f.flags |= acc::STATIC | acc::STATIC_CLOSURE;
        }
        f.attrs = attrs;
        self.check_nodiscard_return(&f, false)?;
        let fidx = {
            let fc = self.cur();
            fc.funcs.push(FuncRef::new(f));
            (fc.funcs.len() - 1) as u32
        };
        let t = self.new_tmp();
        self.line = line;
        self.emit_ext(
            Opcode::DeclareLambdaFunction,
            Operand::Unused,
            Operand::Unused,
            t,
            fidx,
        );
        for (i, (u, _)) in uses.iter().enumerate() {
            let cv = self.lookup_cv(u);
            self.emit_ext(
                Opcode::BindLexical,
                t,
                Operand::Cv(cv),
                Operand::Unused,
                ((i as u32) << 2) | BIND_IMPLICIT,
            );
        }
        Ok(t)
    }

    // ---- classes -------------------------------------------------------------------------------

    fn compile_method(
        &mut self,
        m: &Method,
        class: &AstClass,
        cname: &ZStr,
        promoted: &mut Vec<PropDecl>,
    ) -> CResult<FuncRef> {
        let line = m.line;
        self.line = line;
        check_modifiers(&m.modifiers)?;
        let mut flags = modifiers_to_flags(&m.modifiers);
        let name = ZStr::from_slice(&m.name);
        let lc = m.name.to_ascii_lowercase();
        let disp = format!(
            "{}::{}",
            cname.to_string_lossy(),
            String::from_utf8_lossy(&m.name)
        );
        let is_interface = class.kind == ClassKind::Interface;
        if flags & acc::PPP_MASK == 0 {
            flags |= acc::PUBLIC;
        }
        if m.modifiers.readonly {
            return err("Cannot use 'readonly' as method modifier", line);
        }
        if flags & acc::PRIVATE != 0 && flags & acc::FINAL != 0 && lc != b"__construct" {
            self.compile_warning(
                2,
                "Private methods cannot be final as they are never overridden by other classes",
                line,
            );
        }
        if flags & acc::ABSTRACT != 0 && class.kind != ClassKind::Trait && !class.is_abstract {
            // begin_method_decl
            return err(
                if class.name.is_none() {
                    format!(
                        "Anonymous class method {}() must not be abstract",
                        String::from_utf8_lossy(&m.name)
                    )
                } else if matches!(class.kind, ClassKind::Enum | ClassKind::Interface) {
                    format!(
                        "{} method {disp}() must not be abstract",
                        if class.kind == ClassKind::Enum {
                            "Enum"
                        } else {
                            "Interface"
                        }
                    )
                } else {
                    format!(
                        "Class {} declares abstract method {}() and must therefore be declared abstract",
                        cname.to_string_lossy(),
                        String::from_utf8_lossy(&m.name)
                    )
                },
                line,
            );
        }
        if is_interface {
            if flags & acc::PPP_MASK != acc::PUBLIC {
                return err(
                    format!("Access type for interface method {disp}() must be public"),
                    line,
                );
            }
            if flags & acc::FINAL != 0 {
                return err(format!("Interface method {disp}() must not be final"), line);
            }
            if flags & acc::ABSTRACT != 0 {
                return err(
                    format!("Interface method {disp}() must not be abstract"),
                    line,
                );
            }
            flags |= acc::ABSTRACT;
            if m.body.is_some() {
                return err(
                    format!("Interface function {disp}() cannot contain body"),
                    line,
                );
            }
        }
        if flags & acc::ABSTRACT != 0 && !is_interface {
            if flags & acc::PRIVATE != 0 && class.kind != ClassKind::Trait {
                return err(
                    format!("Abstract function {disp}() cannot be declared private"),
                    line,
                );
            }
            if flags & acc::FINAL != 0 {
                return err("Cannot use the final modifier on an abstract method", line);
            }
            if m.body.is_some() {
                return err(
                    format!("Abstract function {disp}() cannot contain body"),
                    line,
                );
            }
            if class.kind == ClassKind::Class && !class.is_abstract {
                // reported at link time like PHP ("Class %s declares abstract method %s() and must therefore be declared abstract")
            }
        } else if !is_interface && m.body.is_none() {
            return err(
                format!("Non-abstract method {disp}() must contain body"),
                line,
            );
        }
        let is_ctor = lc == b"__construct";
        if is_ctor && flags & acc::STATIC != 0 {
            return err(format!("Method {disp}() cannot be static"), line);
        }
        let saved_owner = self.attr_owner.replace((FnKind::Method, name.clone()));
        let attrs = self.compile_attrs(&m.attrs, target::METHOD, line);
        self.attr_owner = saved_owner;
        let attrs = attrs?;
        // `check_magic_method_implementation` runs once the body is
        // compiled; nodiscard is only needed for its `cannot be #[\NoDiscard]`
        self.check_magic_nodiscard(&lc, m, &disp, &attrs, line)?;
        let cur_abstract = flags & acc::ABSTRACT != 0;
        self.cur_method_abstract = cur_abstract;
        let body: Vec<Stmt> = m.body.clone().unwrap_or_default();
        let mut f = self.compile_function_body(
            FnKind::Method,
            name.clone(),
            disp.clone(),
            &m.params,
            m.return_type.as_ref(),
            m.by_ref,
            &body,
            line,
            m.end_line,
            is_ctor,
            promoted,
            &[],
            None,
            m.doc.as_deref(),
        )?;
        // the declaration's closing `}` ends the function's line range
        f.line_end = f.line_end.max(m.end_line);
        self.cur_method_abstract = false;
        if lc == b"__tostring" && f.ret_type.is_none() {
            f.ret_type = Some(TypeDecl::simple(mask::STRING));
            f.flags |= acc::HAS_RETURN_TYPE;
        }
        f.flags |= flags | attrs_flags(&attrs);
        if is_ctor {
            f.flags |= acc::CTOR;
        }
        f.attrs = attrs;
        // `compile_func_decl_ex` ends the method body with
        // `check_magic_method_implementation`, reported at the
        // declaration's first line
        let line = m.line;
        self.check_magic_method(&lc, &f, &disp, line)?;
        self.check_nodiscard_return(&f, true)?;
        Ok(FuncRef::new(f))
    }

    /// `compile_func_decl` after the body: a void/never return type leaves
    /// nothing for `#[\NoDiscard]` to require.
    fn check_nodiscard_return(&self, f: &Func, is_method: bool) -> CResult<()> {
        let Some(t) = &f.ret_type else { return Ok(()) };
        if f.hook.is_some() || !(t.is_void() || t.is_never()) {
            return Ok(());
        }
        if f.flags & acc::NODISCARD == 0 {
            return Ok(());
        }
        let what = if is_method { "method" } else { "function" };
        let kind_word = if t.is_void() {
            "A void"
        } else {
            "A never returning"
        };
        err(
            format!(
                "{kind_word} {what} does not return a value, but #[\\NoDiscard] requires a return value"
            ),
            f.line_start,
        )
    }

    /// The nodiscard half of `check_magic_method_implementation`.
    fn check_magic_nodiscard(
        &mut self,
        lc: &[u8],
        m: &Method,
        disp: &str,
        attrs: &[AttrDecl],
        line: u32,
    ) -> CResult<()> {
        if !attrs
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(b"NoDiscard"))
        {
            return Ok(());
        }
        // the magic methods whose PHP check list expects MAY_BE_VOID (or no
        // return type at all); `m` keeps the signature for that check only
        let _ = m;
        match lc {
            // `check_magic_method_return_type` raises these as E_COMPILE_ERROR
            // directly, so they carry a backtrace
            b"__clone" | b"__set" | b"__unset" | b"__unserialize" | b"__set_state"
            | b"__construct" | b"__destruct" => {
                err(format!("Method {disp} cannot be #[\\NoDiscard]"), line)
            }
            _ => Ok(()),
        }
    }

    /// `check_magic_method_implementation` (API.c:2821): the checks
    /// run in PHP's own order. A fatal check aborts the member, so only the
    /// first failure is reported; the public-visibility `E_WARNING` that sits
    /// between the argument and the type checks is collected instead.
    fn check_magic_method(&mut self, lc: &[u8], f: &Func, disp: &str, line: u32) -> CResult<()> {
        let n = f.num_params();
        macro_rules! args_err {
            ($c:expr) => {
                if n != $c {
                    Some(if $c == 0 {
                        format!("Method {disp}() cannot take arguments")
                    } else if $c == 1 {
                        format!("Method {disp}() must take exactly 1 argument")
                    } else {
                        format!("Method {disp}() must take exactly {} arguments", $c)
                    })
                } else if (0..$c).any(|i| f.arg_by_ref(i)) {
                    Some(format!(
                        "Method {disp}() cannot take arguments by reference"
                    ))
                } else {
                    None
                }
            };
        }
        macro_rules! non_static_err {
            () => {
                f.is_static()
                    .then(|| format!("Method {disp}() cannot be static"))
            };
        }
        macro_rules! static_err {
            () => {
                (!f.is_static()).then(|| format!("Method {disp}() must be static"))
            };
        }
        macro_rules! arg_type_err {
            ($i:expr, $want:expr) => {
                match f.params.get($i).and_then(|p| p.ty.as_ref()) {
                    Some(t) if !type_accepts(t, $want) => Some(format!(
                        "{disp}(): Parameter #{} (${}) must be of type {} when declared",
                        $i + 1,
                        f.params[$i].name.to_string_lossy(),
                        $want.to_string_plain()
                    )),
                    _ => None,
                }
            };
        }
        // `check_magic_method_return_type`: no declared type at all is
        // legal, `never` always is, and `static` counts as a class type
        macro_rules! ret_type_err {
            ($want:expr) => {
                match f.ret_type.as_ref() {
                    Some(t) if f.flags & acc::HAS_RETURN_TYPE != 0 && !t.is_never() => {
                        let mut extra = t.mask & !$want.mask;
                        let mut complex = !t.classes.is_empty() || t.mask & mask::ITERABLE != 0;
                        if extra & mask::STATIC != 0 {
                            extra &= !mask::STATIC;
                            complex = true;
                        }
                        (extra != 0 || (complex && $want.mask != mask::OBJECT)).then(|| {
                            format!(
                                "{disp}(): Return type must be {} when declared",
                                $want.to_string_plain()
                            )
                        })
                    }
                    _ => None,
                }
            };
        }
        macro_rules! no_return_type_err {
            () => {
                (f.flags & acc::HAS_RETURN_TYPE != 0)
                    .then(|| format!("Method {disp}() cannot declare a return type"))
            };
        }
        let string = TypeDecl::simple(mask::STRING);
        let array = TypeDecl::simple(mask::ARRAY);
        let void = TypeDecl::simple(mask::VOID);
        let bool_ty = TypeDecl::simple(mask::BOOL);
        let debug = TypeDecl::simple(mask::ARRAY | mask::NULL);
        let object = TypeDecl::simple(mask::OBJECT);
        // the fatal checks that precede `check_magic_method_public`
        let before = match lc {
            b"__construct" => non_static_err!(),
            b"__destruct" | b"__clone" => args_err!(0).or_else(|| non_static_err!()),
            b"__get" | b"__isset" | b"__unset" => args_err!(1).or_else(|| non_static_err!()),
            b"__set" | b"__call" => args_err!(2).or_else(|| non_static_err!()),
            b"__callstatic" => args_err!(2).or_else(|| static_err!()),
            b"__set_state" => args_err!(1).or_else(|| static_err!()),
            b"__tostring" | b"__debuginfo" | b"__serialize" | b"__sleep" | b"__wakeup" => {
                args_err!(0).or_else(|| non_static_err!())
            }
            b"__unserialize" => args_err!(1).or_else(|| non_static_err!()),
            b"__invoke" => non_static_err!(),
            _ => None,
        };
        if let Some(msg) = before {
            return err(msg, line);
        }
        // `check_magic_method_public` is an E_WARNING, not an error
        if f.visibility() != acc::PUBLIC
            && matches!(
                lc,
                b"__get"
                    | b"__set"
                    | b"__isset"
                    | b"__unset"
                    | b"__call"
                    | b"__callstatic"
                    | b"__tostring"
                    | b"__debuginfo"
                    | b"__serialize"
                    | b"__unserialize"
                    | b"__set_state"
                    | b"__invoke"
                    | b"__sleep"
                    | b"__wakeup"
            )
        {
            self.compile_warning(
                2,
                format!("The magic method {disp}() must have public visibility"),
                line,
            );
        }
        // the type checks that follow it
        let after = match lc {
            b"__construct" => no_return_type_err!(),
            b"__destruct" => no_return_type_err!(),
            b"__clone" => ret_type_err!(&void),
            b"__get" => arg_type_err!(0, &string),
            b"__set" => arg_type_err!(0, &string).or_else(|| ret_type_err!(&void)),
            b"__unset" => arg_type_err!(0, &string).or_else(|| ret_type_err!(&void)),
            b"__isset" => arg_type_err!(0, &string).or_else(|| ret_type_err!(&bool_ty)),
            b"__call" => arg_type_err!(0, &string).or_else(|| arg_type_err!(1, &array)),
            b"__callstatic" => arg_type_err!(0, &string).or_else(|| arg_type_err!(1, &array)),
            b"__tostring" => ret_type_err!(&string),
            b"__debuginfo" => ret_type_err!(&debug),
            b"__serialize" => ret_type_err!(&array),
            b"__unserialize" => arg_type_err!(0, &array).or_else(|| ret_type_err!(&void)),
            b"__set_state" => arg_type_err!(0, &array).or_else(|| ret_type_err!(&object)),
            b"__sleep" => ret_type_err!(&array),
            b"__wakeup" => ret_type_err!(&void),
            _ => None,
        };
        match after {
            Some(msg) => err(msg, line),
            None => Ok(()),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Hook compilation uses the property declaration and its enclosing class context"
    )]
    pub(crate) fn compile_hooks(
        &mut self,
        hooks: &[PropertyHook],
        prop: &ZStr,
        ty: Option<&TypeDecl>,
        cname: &ZStr,
        line: u32,
        prop_flags: u32,
        is_interface: bool,
    ) -> CResult<[Option<FuncRef>; 2]> {
        let mut out: [Option<FuncRef>; 2] = [None, None];
        let saved_prop = self.cur_hook_prop.replace(prop.clone());
        // `compile_property_hooks`' own checks run before the hook loop
        if prop_flags & acc::READONLY != 0 {
            self.cur_hook_prop = saved_prop;
            return err("Hooked properties cannot be readonly", line);
        }
        if hooks.is_empty() {
            self.cur_hook_prop = saved_prop;
            return err("Property hook list must not be empty", line);
        }
        if prop_flags & acc::STATIC != 0 {
            self.cur_hook_prop = saved_prop;
            return err("Cannot declare hooks for static property", line);
        }
        for h in hooks {
            if let Err(e) = check_modifiers(&h.modifiers) {
                self.cur_hook_prop = saved_prop;
                return Err(e);
            }
            // each hook reports on its own line, not the property's
            let hline = if h.line == 0 { line } else { h.line };
            // a hook is private only when it or its property is
            let hook_private = h.modifiers.private || (prop_flags & acc::PPP_MASK) == acc::PRIVATE;
            let abstract_hook = is_interface
                || (prop_flags & acc::ABSTRACT != 0 && matches!(h.body, HookBody::None));
            // `;` is legal for a hook on a class that is not yet known to be
            // concrete; the link-time abstract check reports it instead
            let bodyless = matches!(h.body, HookBody::None);
            if h.modifiers.is_final && hook_private {
                self.cur_hook_prop = saved_prop;
                return err("Property hook cannot be both final and private", hline);
            }
            if abstract_hook {
                if !bodyless {
                    self.cur_hook_prop = saved_prop;
                    return err("Abstract property hook cannot have body", hline);
                }
                if hook_private {
                    self.cur_hook_prop = saved_prop;
                    return err("Property hook cannot be both abstract and private", hline);
                }
                if h.modifiers.is_final {
                    self.cur_hook_prop = saved_prop;
                    return err("Property hook cannot be both abstract and final", hline);
                }
            } else if bodyless && prop_flags & (acc::ABSTRACT | acc::VIRTUAL) == 0 && !is_interface
            {
                // a plain backed property's hook needs a body; a virtual one
                // (`get; set;`) is the property hook form without a body
                self.cur_hook_prop = saved_prop;
                return err("Non-abstract property hook must have a body", hline);
            }
            let lc = h.name.to_ascii_lowercase();
            let is_set = match lc.as_slice() {
                b"get" => false,
                b"set" => true,
                _ => {
                    self.cur_hook_prop = saved_prop;
                    return err(
                        format!(
                            "Unknown hook \"{}\" for property {}::${}, expected \"get\" or \"set\"",
                            String::from_utf8_lossy(&h.name),
                            cname.to_string_lossy(),
                            prop.to_string_lossy()
                        ),
                        hline,
                    );
                }
            };
            if out[is_set as usize].is_some() {
                self.cur_hook_prop = saved_prop;
                return err(
                    format!(
                        "Cannot redeclare property hook \"{}\"",
                        String::from_utf8_lossy(&lc)
                    ),
                    hline,
                );
            }
            if is_set && let Some(ps) = &h.params {
                if ps.len() != 1 {
                    self.cur_hook_prop = saved_prop;
                    return err(
                        format!(
                            "{} hook of property {}::${} must accept exactly one parameters",
                            String::from_utf8_lossy(&h.name),
                            cname.to_string_lossy(),
                            prop.to_string_lossy()
                        ),
                        hline,
                    );
                }
                let pv = &ps[0];
                let pn = String::from_utf8_lossy(&pv.name).into_owned();
                for (bad, why) in [
                    (pv.by_ref, "must not be pass-by-reference"),
                    (pv.variadic, "must not be variadic"),
                    (pv.default.is_some(), "must not have a default value"),
                ] {
                    if bad {
                        self.cur_hook_prop = saved_prop;
                        return err(
                            format!(
                                "Parameter ${pn} of {} hook {}::${} {why}",
                                String::from_utf8_lossy(&h.name),
                                cname.to_string_lossy(),
                                prop.to_string_lossy()
                            ),
                            hline,
                        );
                    }
                }
                // `(prop_type_ast != NULL) != (value_param_ast->child[0] != NULL)`
                if ty.is_some() != pv.ty.is_some() {
                    self.cur_hook_prop = saved_prop;
                    return err(
                        format!(
                            "Type of parameter ${pn} of hook {}::${}::set must be compatible with property type",
                            cname.to_string_lossy(),
                            prop.to_string_lossy()
                        ),
                        hline,
                    );
                }
            }
            let name = ZStr::from(format!(
                "${}::{}",
                prop.to_string_lossy(),
                String::from_utf8_lossy(&lc)
            ));
            let disp = format!("{}::{}", cname.to_string_lossy(), name.to_string_lossy());
            let params: Vec<Param> = if is_set {
                match &h.params {
                    Some(p) => p.clone(),
                    None => vec![Param {
                        attrs: vec![],
                        modifiers: Modifiers::default(),
                        ty: None,
                        by_ref: false,
                        variadic: false,
                        name: b"value".to_vec(),
                        default: None,
                        hooks: None,
                        doc: None,
                        line: 0,
                        name_span: h.span,
                        span: h.span,
                    }],
                }
            } else {
                if h.params.is_some() {
                    self.cur_hook_prop = saved_prop;
                    return err(
                        format!(
                            "get hook of property {}::${} must not have a parameter list",
                            cname.to_string_lossy(),
                            prop.to_string_lossy()
                        ),
                        hline,
                    );
                }
                vec![]
            };
            let (body, short): (Vec<Stmt>, Option<Expr>) = match &h.body {
                HookBody::None => (vec![], None),
                HookBody::Block(b) => (b.clone(), None),
                HookBody::Short(e) => {
                    if is_set {
                        // `set => expr;` assigns expr to the backing property
                        let assign = Expr {
                            kind: ExprKind::Assign(
                                Box::new(Expr {
                                    kind: ExprKind::Prop(
                                        Box::new(Expr {
                                            kind: ExprKind::Var(b"this".to_vec()),
                                            line: e.line,
                                            span: e.span,
                                        }),
                                        php_ast::MemberName::Ident(prop.to_vec()),
                                    ),
                                    line: e.line,
                                    span: e.span,
                                }),
                                Box::new(e.clone()),
                            ),
                            line: e.line,
                            span: e.span,
                        };
                        (
                            vec![Stmt {
                                kind: StmtKind::Expr(assign),
                                line: e.line,
                                span: e.span,
                            }],
                            None,
                        )
                    } else {
                        (
                            vec![Stmt {
                                kind: StmtKind::Return(Some(e.clone())),
                                line: e.line,
                                span: e.span,
                            }],
                            None,
                        )
                    }
                }
            };
            let _ = short;
            // the get hook's declared return type is the property type, and
            // the set hook returns void; both are needed *while* the body is
            // compiled so its returns carry VERIFY_RETURN_TYPE
            let rt: Option<Type> = if is_set {
                None
            } else {
                ty.map(|t| {
                    Type::Named(php_ast::Name {
                        kind: NameKind::Unqualified,
                        text: t.to_string_plain().into_bytes(),
                        span: h.span,
                    })
                })
            };
            let mut promoted = Vec::new();
            self.pending_hook = Some((prop.clone(), is_set as u32));
            self.cur_hook_prop = Some(prop.clone());
            let mut f = self.compile_function_body(
                FnKind::Method,
                name.clone(),
                disp,
                &params,
                rt.as_ref(),
                h.by_ref,
                &body,
                hline,
                h.end_line,
                false,
                &mut promoted,
                &[],
                None,
                None,
            )?;
            if is_set {
                f.ret_type = Some(TypeDecl::simple(mask::VOID));
                if f.params.len() == 1 && f.params[0].ty.is_none() {
                    f.params[0].ty = ty.cloned();
                }
            } else if let Some(t) = ty {
                // the get hook's return type is the property type, so its
                // return value is checked against it (`compile_property_hooks`)
                f.ret_type = Some(t.clone());
                f.flags |= acc::HAS_RETURN_TYPE;
            }
            f.flags |= modifiers_to_flags(&h.modifiers) | acc::PUBLIC;
            if h.by_ref {
                f.flags |= acc::RETURN_REFERENCE;
            }
            if matches!(h.body, HookBody::None) {
                f.flags |= acc::ABSTRACT;
                f.body = FuncBody::None;
            }
            f.hook = Some((prop.clone(), is_set));
            f.attrs = self.compile_attrs(&h.attrs, target::METHOD, h.line)?;
            f.flags |= attrs_flags(&f.attrs) & (acc::OVERRIDE | acc::DEPRECATED);
            out[is_set as usize] = Some(FuncRef::new(f));
        }
        self.cur_hook_prop = saved_prop;
        Ok(out)
    }

    /// Compile a class declaration. Top-level classes that can be early
    /// bound are hoisted; others get a DECLARE_CLASS op. Anonymous classes
    /// return the class-name operand.
    pub(crate) fn compile_class_decl(
        &mut self,
        c: &AstClass,
        toplevel: bool,
    ) -> CResult<Option<Operand>> {
        let line = c.line;
        let decl_end = c.end_line.max(line);
        self.line = line;
        let is_anon = c.name.is_none();
        let name: ZStr = match &c.name {
            Some(n) => {
                let lc = n.to_ascii_lowercase();
                // `assert_valid_class_name`: "_" is only deprecated
                if n.as_slice() == b"_" {
                    let what = match c.kind {
                        ClassKind::Interface => "an interface name",
                        ClassKind::Trait => "a trait name",
                        ClassKind::Enum => "an enum name",
                        _ => "a class name",
                    };
                    self.compile_warning(
                        crate::vm::E::DEPRECATED,
                        format!("Using \"_\" as {what} is deprecated since 8.4"),
                        line,
                    );
                }
                // `assert_valid_class_name`: full kind phrase + double quotes
                let what = match c.kind {
                    ClassKind::Interface => "an interface name",
                    ClassKind::Trait => "a trait name",
                    ClassKind::Enum => "an enum name",
                    _ => "a class name",
                };
                self.check_class_name_valid(n, line, what)?;
                let full = self.join_ns_pub(n);
                if let Some(imported) = self.use_class.get(&lc)
                    && imported.to_ascii_lowercase() != full.to_ascii_lowercase()
                {
                    return err(
                        format!(
                            "Cannot redeclare {} {} (previously declared as local import)",
                            kind_word(c.kind),
                            full.to_string_lossy()
                        ),
                        line,
                    );
                }
                self.register_seen_symbol(full.to_ascii_lowercase().as_bytes(), SEEN_CLASS);
                full
            }
            None => {
                let prefix: Vec<u8> = if let Some(p) = c.extends.first() {
                    self.resolve_class_name(p, line)?.to_vec()
                } else if let Some(i) = c.implements.first() {
                    self.resolve_class_name(i, line)?.to_vec()
                } else {
                    b"class".to_vec()
                };
                let mut v = prefix;
                v.extend_from_slice(b"@anonymous\0");
                v.extend_from_slice(&self.filename);
                v.extend_from_slice(
                    format!(":{}${:x}", line, crate::compile::next_rtd_key()).as_bytes(),
                );
                ZStr::new(v)
            }
        };
        // compile_class_decl: CG(active_class_entry) != NULL
        if !is_anon && !self.class_ctx.is_empty() {
            return err("Class declarations may not be nested", line);
        }
        let mut flags = 0u32;
        match c.kind {
            ClassKind::Interface => flags |= cflags::INTERFACE,
            ClassKind::Trait => flags |= cflags::TRAIT,
            ClassKind::Enum => flags |= cflags::ENUM | cflags::FINAL,
            ClassKind::Class => {}
        }
        if c.is_abstract {
            flags |= cflags::ABSTRACT;
        }
        if c.is_final {
            flags |= cflags::FINAL;
        }
        if c.readonly {
            flags |= cflags::READONLY;
        }
        if let Some(e) = c.mod_err {
            let msg = match e {
                ModifierError::FinalAbstractClass => {
                    "Cannot use the final modifier on an abstract class".to_string()
                }
                ModifierError::AnonClass(m) => {
                    format!("Cannot use the {m} modifier on an anonymous class")
                }
                ModifierError::Duplicate(m) => {
                    format!("Multiple {m} modifiers are not allowed")
                }
                _ => unreachable!(),
            };
            return throw_err(msg, c.mod_err_line);
        }
        if is_anon {
            // PHP marks anonymous classes with ACC_ANON_CLASS only
            flags |= cflags::ANON;
        }
        let parent = match (c.kind, c.extends.first()) {
            (ClassKind::Class, Some(p)) => {
                let lc = p.text.to_ascii_lowercase();
                if p.kind == NameKind::Unqualified && Self::is_special_class(&lc) {
                    return err(
                        format!(
                            "Cannot use \"{}\" as class name, as it is reserved",
                            String::from_utf8_lossy(&p.text)
                        ),
                        line,
                    );
                }
                Some(self.resolve_class_name(p, line)?)
            }
            _ => None,
        };
        let mut interfaces = Vec::new();
        let iface_names: &[php_ast::Name] = if c.kind == ClassKind::Interface {
            &c.extends
        } else {
            &c.implements
        };
        for i in iface_names {
            let lc = i.text.to_ascii_lowercase();
            if i.kind == NameKind::Unqualified && Self::is_special_class(&lc) {
                return err(
                    format!(
                        "Cannot use \"{}\" as interface name, as it is reserved",
                        String::from_utf8_lossy(&i.text)
                    ),
                    line,
                );
            }
            interfaces.push(self.resolve_class_name(i, line)?);
        }
        let mut enum_backing = 0;
        if let Some(bt) = &c.backing_type {
            let (td, _) = self.compile_type(bt, false, line)?;
            if td.mask != mask::LONG && td.mask != mask::STRING || !td.classes.is_empty() {
                return err(
                    format!(
                        "Enum backing type must be int or string, {} given",
                        td.to_string_plain()
                    ),
                    line,
                );
            }
            enum_backing = td.mask;
            flags |= cflags::BACKED_ENUM;
        }
        let saved_attr_scope = self.attr_scope.replace(ClassCtx {
            name: name.clone(),
            is_trait: c.kind == ClassKind::Trait,
            is_interface: c.kind == ClassKind::Interface,
            has_parent: parent.is_some(),
        });
        let attrs = self.compile_attr_list(&c.attrs);
        self.attr_scope = saved_attr_scope;
        let mut attrs = attrs?;
        self.validate_attrs(
            &mut attrs,
            target::CLASS,
            0,
            Some((&name, flags)),
            c.kw_line,
        )?;
        // the validator sets the flag only when it accepted the class
        if attrs.iter().any(|a| {
            a.name.eq_ignore_ascii_case(b"AllowDynamicProperties") && a.validation_error.is_none()
        }) {
            flags |= cflags::ALLOW_DYNAMIC_PROPERTIES;
        }
        if attrs
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(b"Attribute"))
        {
            flags |= cflags::ATTRIBUTE;
        }
        // `#[\Deprecated]` on the class itself: `use`ing it as a trait warns
        if attrs
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(b"Deprecated") && a.validation_error.is_none())
        {
            flags |= cflags::DEPRECATED;
        }

        // members
        self.class_ctx.push(ClassCtx {
            name: name.clone(),
            is_trait: c.kind == ClassKind::Trait,
            is_interface: c.kind == ClassKind::Interface,
            has_parent: parent.is_some(),
        });
        let saved_parent = std::mem::replace(&mut self.cur_parent_name, parent.clone());
        let saved_ro = std::mem::replace(&mut self.cur_class_readonly, c.readonly);
        let saved_props = std::mem::take(&mut self.cur_class_props);
        // nested function contexts don't see an enclosing class' loops etc.
        let r = self.compile_class_members(c, &name, flags, c.kw_line);
        self.class_ctx.pop();
        self.cur_parent_name = saved_parent;
        self.cur_class_readonly = saved_ro;
        self.cur_class_props = saved_props;
        let (consts, props, methods, cases, traits, trait_rules) = r?;

        let decl = ClassDeclRef::new(ClassDecl {
            name: name.clone(),
            kind: c.kind,
            flags,
            parent: parent.clone(),
            interfaces: interfaces.clone(),
            traits: traits.clone(),
            trait_rules,
            consts,
            props,
            methods,
            cases,
            enum_backing,
            attrs,
            doc: c.doc.as_ref().map(|d| ZStr::from_slice(d)),
            filename: self.filename.clone(),
            line_start: line,
            line_end: decl_end,
        });

        // compile_class_decl: reset the lineno for the final opcodes and
        // errors after compiling the members
        self.line = line;
        if is_anon {
            let f = self.cur();
            f.classes.push(decl);
            let idx = (f.classes.len() - 1) as u32;
            let t = self.new_tmp();
            self.emit_ext(
                Opcode::DeclareAnonClass,
                Operand::Unused,
                Operand::Unused,
                t,
                idx,
            );
            return Ok(Some(t));
        }

        let lc = name.to_ascii_lowercase().to_vec();
        // `compile_class_decl`: a toplevel class with no interfaces or
        // traits is linked at compile time when it has no parent, or its
        // parent is already linked. Preceding opcodes do not matter — a
        // parentless class is in the class table before the file runs.
        // A missing parent stays `DECLARE_CLASS` so a preceding
        // `spl_autoload_register()` / `class_alias()` still runs first.
        // A class or interface declaring its own `__toString()` implicitly
        // implements `Stringable` (`ce->num_interfaces > 0`), which also
        // disables early binding (traits cannot implement interfaces).
        let has_implicit_stringable = c.kind != ClassKind::Trait
            && decl
                .methods
                .iter()
                .any(|m| m.name.as_bytes().eq_ignore_ascii_case(b"__tostring"));
        let can_early_bind = toplevel
            && interfaces.is_empty()
            && traits.is_empty()
            && !has_implicit_stringable
            && c.kind != ClassKind::Enum
            && !self.is_eval
            && !self.has_deferred_hook_variance(&decl)
            && match &parent {
                None => true,
                Some(p) => {
                    let plc = p.to_ascii_lowercase().to_vec();
                    if self.env.class_exists(&plc) || self.bound_classes.contains(&plc) {
                        // A parent bound in this compilation also lets the
                        // inheritance check run now; unresolved type names
                        // defer the class to `DECLARE_CLASS`.
                        match self.known_classes.get(&plc) {
                            Some(pd) => self.members_can_early_bind(pd, &decl),
                            None => self.inherited_methods_can_early_bind(&plc, &decl),
                        }
                    } else {
                        false
                    }
                }
            };
        if can_early_bind && !self.env.class_exists(&lc) && !self.bound_classes.contains(&lc) {
            self.bound_classes.push(lc.clone());
            self.known_classes.insert(lc, decl.clone());
            self.hoisted_classes.push(decl);
            return Ok(None);
        }
        let f = self.cur();
        f.classes.push(decl);
        let idx = (f.classes.len() - 1) as u32;
        let n = self.lit(Zval::Str(name));
        self.emit_ext(
            Opcode::DeclareClass,
            n,
            Operand::Unused,
            Operand::Unused,
            idx,
        );
        Ok(None)
    }

    /// `num_hooked_prop_variance_checks`: a set hook whose value parameter
    /// could not be compared with the property type while compiling keeps the
    /// class out of early binding, so the names it uses are loaded by then.
    fn has_deferred_hook_variance(&self, decl: &ClassDecl) -> bool {
        decl.props.iter().any(|p| {
            let Some(pty) = &p.ty else {
                return false;
            };
            let Some(vty) = p.hooks[1]
                .as_ref()
                .and_then(|h| h.params.first())
                .and_then(|x| x.ty.as_ref())
            else {
                return false;
            };
            !self.type_resolves(pty) || !self.type_resolves(vty)
        })
    }

    /// Does every class named by `ty` exist in the class table right now?
    /// Symbolic `self`/`parent`/`static` need no lookup.
    fn type_resolves(&self, ty: &TypeDecl) -> bool {
        let resolves = |n: &ZStr| {
            let lc = n.to_ascii_lowercase().to_vec();
            let lc = lc.as_slice();
            lc == b"self"
                || lc == b"parent"
                || lc == b"static"
                || self.env.class_exists(lc)
                || self.known_classes.contains_key(lc)
        };
        ty.classes.iter().all(|c| match c {
            TypeClass::Name(n) => resolves(n),
            TypeClass::Inter(ns) => ns.iter().all(resolves),
        })
    }

    fn inherited_methods_can_early_bind(&self, parent: &[u8], child: &ClassDecl) -> bool {
        // A variance dependency needs class types on at least one side of a
        // typed override. New methods never contribute to this decision.
        let relevant = |ty: &Option<TypeDecl>| {
            ty.as_ref()
                .is_some_and(|t| t.has_classes() || t.mask & mask::OBJECT != 0)
        };
        let overrides: Vec<_> = child
            .methods
            .iter()
            .filter(|f| relevant(&f.ret_type) || f.params.iter().any(|p| relevant(&p.ty)))
            .collect();
        if overrides.is_empty() {
            return true;
        }
        let names: Vec<_> = overrides.iter().map(|f| f.name.as_bytes()).collect();
        overrides
            .into_iter()
            .zip(self.env.inherited_methods(parent, &names))
            .all(|(child, parent)| parent.is_none_or(|parent| self.method_ready(child, &parent)))
    }

    fn method_ready(&self, child: &Func, parent: &Func) -> bool {
        if (parent.flags & (acc::PRIVATE | acc::CTOR) != 0 && parent.flags & acc::ABSTRACT == 0)
            || child.required > parent.required
            || (parent.returns_ref() && !child.returns_ref())
            || (!child.is_variadic()
                && (parent.is_variadic() || parent.params.len() > child.params.len()))
        {
            return true;
        }
        fn class_names(group: &TypeClass) -> &[ZStr] {
            match group {
                TypeClass::Name(name) => std::slice::from_ref(name),
                TypeClass::Inter(names) => names,
            }
        }
        let ready = |sub: &TypeDecl, sup: &TypeDecl| {
            // A name already admitted by the other signature needs no class
            // lookup. This also handles a narrowed union or intersection.
            let matches_declared_types = || {
                sub.mask & !sup.mask == 0
                    && sub.classes.iter().all(|sub| {
                        sup.classes.iter().any(|sup| {
                            class_names(sup).iter().all(|required| {
                                class_names(sub)
                                    .iter()
                                    .any(|name| name.eq_ignore_ascii_case(required))
                            })
                        })
                    })
            };
            matches_declared_types()
                || sub.is_never()
                || sup.is_mixed()
                || !sub.has_classes()
                || (!sup.has_classes() && sup.mask & mask::OBJECT == 0)
                || (self.type_resolves(sub) && self.type_resolves(sup))
        };
        let mut parameters_ready = true;
        for index in 0..parent.params.len().max(child.params.len()) {
            let Some(pp) = parent
                .params
                .get(index)
                .or_else(|| parent.is_variadic().then(|| parent.params.last()).flatten())
            else {
                continue;
            };
            let Some(cp) = child
                .params
                .get(index)
                .or_else(|| child.is_variadic().then(|| child.params.last()).flatten())
            else {
                return true;
            };
            if pp.by_ref != cp.by_ref {
                return true;
            }
            match (&pp.ty, &cp.ty) {
                (Some(pt), Some(ct)) => parameters_ready &= ready(pt, ct),
                (None, Some(ct)) if !ct.is_mixed() => return true,
                _ => {}
            }
        }
        match (&child.ret_type, &parent.ret_type) {
            (Some(ct), Some(pt)) => parameters_ready && ready(ct, pt),
            (None, Some(_)) => true,
            _ => parameters_ready,
        }
    }

    /// `can_early_bind`: the inheritance check of an overridden member
    /// that has to look up a class not yet in the class table yields
    /// INHERITANCE_UNRESOLVED, and the class is declared at runtime instead.
    fn members_can_early_bind(&self, parent: &ClassDecl, child: &ClassDecl) -> bool {
        let resolves = |t: &Option<TypeDecl>| t.as_ref().is_none_or(|t| self.type_resolves(t));
        for pm in &parent.methods {
            // private non-abstract parent methods are not inheritance-checked,
            // and neither is a non-abstract constructor
            if (pm.flags & acc::PRIVATE != 0 && pm.flags & acc::ABSTRACT == 0)
                || (pm.flags & acc::CTOR != 0 && pm.flags & acc::ABSTRACT == 0)
            {
                continue;
            }
            let Some(cm) = child
                .methods
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(&pm.name))
            else {
                continue;
            };
            if !resolves(&pm.ret_type) || !resolves(&cm.ret_type) {
                return false;
            }
            for p in pm.params.iter().chain(cm.params.iter()) {
                if !resolves(&p.ty) {
                    return false;
                }
            }
        }
        for pp in &parent.props {
            if pp.flags & acc::PRIVATE != 0 {
                continue;
            }
            let (Some(pt), Some(cp)) = (
                &pp.ty,
                child
                    .props
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&pp.name)),
            ) else {
                continue;
            };
            if let Some(ct) = &cp.ty
                && (!self.type_resolves(pt) || !self.type_resolves(ct))
            {
                return false;
            }
        }
        for pc in &parent.consts {
            let (Some(pt), Some(cc)) = (
                &pc.ty,
                child
                    .consts
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&pc.name)),
            ) else {
                continue;
            };
            if let Some(ct) = &cc.ty
                && (!self.type_resolves(pt) || !self.type_resolves(ct))
            {
                return false;
            }
        }
        true
    }

    #[allow(clippy::type_complexity)]
    fn compile_class_members(
        &mut self,
        c: &AstClass,
        cname: &ZStr,
        _cflags: u32,
        decl_line: u32,
    ) -> CResult<(
        Vec<ConstDecl>,
        OwnedVec<PropDecl>,
        Vec<FuncRef>,
        Vec<CaseDecl>,
        Vec<ZStr>,
        Vec<TraitRule>,
    )> {
        let mut consts: Vec<ConstDecl> = Vec::new();
        let mut props: OwnedVec<PropDecl> = OwnedVec::new();
        let mut methods: Vec<FuncRef> = Vec::new();
        let mut cases: Vec<CaseDecl> = Vec::new();
        let mut traits: Vec<ZStr> = Vec::new();
        let mut rules: Vec<TraitRule> = Vec::new();
        let cn = cname.to_string_lossy();
        // collect declared property names first (promotion conflict checks)
        for m in &c.members {
            if let Member::Properties { props: ps, .. } = m {
                for p in ps {
                    self.cur_class_props.push(ZStr::from_slice(&p.name));
                }
            }
        }
        for m in &c.members {
            match m {
                Member::Properties {
                    attrs,
                    modifiers,
                    ty,
                    props: ps,
                } => {
                    if c.kind == ClassKind::Enum {
                        // `compile_prop_decl` reports the property's line
                        return err(
                            format!("Enum {cn} cannot include properties"),
                            ps.first().map_or(self.line, |p| p.line),
                        );
                    }
                    check_modifiers(modifiers)?;
                    let mut flags = modifiers_to_flags(modifiers);
                    if flags & acc::PPP_MASK == 0 {
                        flags |= acc::PUBLIC;
                    }
                    // the declaration is reported on the property's own line
                    self.line = ps.first().map_or(self.line, |p| p.line);
                    // `compile_prop_decl` checks these before the property loop
                    if flags & acc::FINAL != 0 && flags & acc::PRIVATE != 0 {
                        return err("Property cannot be both final and private", self.line);
                    }
                    if c.kind == ClassKind::Interface {
                        if flags & acc::FINAL != 0 {
                            return err("Property in interface cannot be final", self.line);
                        }
                        if flags & (acc::PROTECTED | acc::PRIVATE) != 0 {
                            return err(
                                "Property in interface cannot be protected or private",
                                self.line,
                            );
                        }
                        if flags & acc::ABSTRACT != 0 {
                            return err(
                                "Property in interface cannot be explicitly abstract. All interface members are implicitly abstract",
                                self.line,
                            );
                        }
                        // `compile_prop_decl`'s per-property loop
                        if let Some(p) = ps.iter().find(|p| p.hooks.is_none()) {
                            return err("Interfaces may only include hooked properties", p.line);
                        }
                        flags |= acc::ABSTRACT;
                    }
                    if c.readonly {
                        flags |= acc::READONLY;
                    }
                    let raw_flags = flags;
                    flags = finalize_prop_flags(flags);
                    // reported on the first property's line
                    let at = ps.first().map_or(self.line, |p| p.line);
                    let td = match ty {
                        Some(t) => Some(self.compile_type(t, false, at)?.0),
                        None => None,
                    };
                    let saved_hook_prop = self.cur_hook_prop.clone();
                    for p in ps {
                        // `__PROPERTY__` in the default and in property attributes
                        // (compile_prop_decl sets active_property_info_name
                        // before either is compiled)
                        self.cur_hook_prop = Some(ZStr::from_slice(&p.name));
                        let prop_attrs = self.compile_attrs(attrs, target::PROPERTY, p.line)?;
                        let pname = String::from_utf8_lossy(&p.name).into_owned();
                        check_set_visibility(raw_flags, td.is_some(), &cn, &pname, self.line)?;
                        let prop_doc = p.doc.as_ref().map(|d| ZStr::from_slice(d));
                        if let Some(t) = &td
                            && (t.is_void() || t.is_never() || t.mask & mask::CALLABLE != 0)
                        {
                            return err(
                                format!(
                                    "Property {cn}::${pname} cannot have type {}",
                                    t.to_string_plain()
                                ),
                                p.line,
                            );
                        }
                        if flags & acc::ABSTRACT != 0 && p.hooks.is_none() {
                            return err(
                                "Only hooked properties may be declared abstract",
                                self.line,
                            );
                        }
                        if flags & acc::READONLY != 0 {
                            if td.is_none() {
                                return err(
                                    format!("Readonly property {cn}::${pname} must have type"),
                                    self.line,
                                );
                            }
                            if p.default.is_some() {
                                return err(
                                    format!(
                                        "Readonly property {cn}::${pname} cannot have default value"
                                    ),
                                    self.line,
                                );
                            }
                            if flags & acc::STATIC != 0 {
                                return err(
                                    format!("Static property {cn}::${pname} cannot be readonly"),
                                    self.line,
                                );
                            }
                        }
                        if props.iter().any(|x| x.name.as_bytes() == p.name.as_slice()) {
                            return err(format!("Cannot redeclare {cn}::${pname}"), self.line);
                        }
                        let default = match &p.default {
                            Some(d) => {
                                let previous =
                                    if c.kind != ClassKind::Trait && flags & acc::STATIC != 0 {
                                        consts.as_slice()
                                    } else {
                                        &[]
                                    };
                                let mut ce = self.compile_decl_expr(d, false, previous)?;
                                if let Some(text) = class_literal_string(&ce) {
                                    ce = CExpr::Lit(Zval::Str(text));
                                }
                                if let (Some(t), CExpr::Lit(Zval::Long(l))) = (&td, &ce)
                                    && t.mask & mask::DOUBLE != 0
                                    && t.mask & mask::LONG == 0
                                    && !t.is_mixed()
                                {
                                    ce = CExpr::Lit(Zval::Double(*l as f64));
                                }
                                if let (Some(t), CExpr::Lit(v)) = (&td, &ce)
                                    && !default_valid_for(t, v)
                                {
                                    if matches!(v, Zval::Null)
                                        && !t.allows_null()
                                        && t.classes
                                            .iter()
                                            .all(|c| !matches!(c, TypeClass::Inter(_)))
                                    {
                                        // `TYPE_FULL_MASK(type) |= MAY_BE_NULL`
                                        let mut nullable = t.clone();
                                        nullable.mask |= crate::types::mask::NULL;
                                        return err(
                                            format!(
                                                "Default value for property of type {} may not be null. Use the nullable type {} to allow null default value",
                                                t.to_string_plain(),
                                                nullable.to_string_plain()
                                            ),
                                            p.line,
                                        );
                                    }
                                    return err(
                                        format!(
                                            "Cannot use {} as default value for property {cn}::${pname} of type {}",
                                            lit_type_name(v),
                                            t.to_string_plain()
                                        ),
                                        p.line,
                                    );
                                }
                                Some(ce)
                            }
                            None => {
                                if td.is_none() && p.hooks.is_none() {
                                    Some(CExpr::Lit(Zval::Null))
                                } else {
                                    None
                                }
                            }
                        };
                        let mut hooks = [None, None];
                        let mut pflags = flags | (attrs_flags(&prop_attrs) & acc::OVERRIDE);
                        if prop_is_virtual(c.kind, &p.name, p.hooks.as_deref()) {
                            pflags |= acc::VIRTUAL;
                        }
                        if let Some(hs) = &p.hooks {
                            hooks = self.compile_hooks(
                                hs,
                                &ZStr::from_slice(&p.name),
                                td.as_ref(),
                                cname,
                                self.line,
                                pflags,
                                c.kind == ClassKind::Interface,
                            )?;
                            pflags |= acc::HAS_HOOKS;
                            // `verify_hooked_property`: an abstract
                            // property needs at least one abstract hook
                            if pflags & acc::ABSTRACT != 0
                                && !hooks.iter().flatten().any(|h| h.is_abstract())
                                && c.kind != ClassKind::Interface
                            {
                                return err(
                                    format!(
                                        "Abstract property {cn}::${pname} must specify at least one abstract hook"
                                    ),
                                    // `CG(lineno)` is the last hook's line
                                    p.hooks
                                        .as_ref()
                                        .and_then(|h| h.last())
                                        .map_or(self.line, |h| h.line),
                                );
                            }
                            // `verify_hooked_property` runs at compile
                            // time only for a class without a parent (a child
                            // may still lose VIRTUAL to its parent's slot);
                            // an abstract property is only checked at link time
                            // so an unreached `assert()` body never reports.
                            if pflags & acc::VIRTUAL != 0
                                && default.is_some()
                                && pflags & acc::ABSTRACT == 0
                                && !self.class_ctx.last().is_some_and(|x| x.has_parent)
                            {
                                return err(
                                    format!(
                                        "Cannot specify default value for virtual hooked property {cn}::${pname}"
                                    ),
                                    // `CG(lineno)` is the last hook's line
                                    p.hooks
                                        .as_ref()
                                        .and_then(|h| h.last())
                                        .map_or(self.line, |h| h.line),
                                );
                            }
                            // `verify_hooked_property`: a virtual property
                            // without both hooks must not set set-visibility
                            if pflags & acc::VIRTUAL != 0
                                && pflags & acc::PPP_SET_MASK != 0
                                && (hooks[0].is_none() || hooks[1].is_none())
                            {
                                let prefix = if hooks[0].is_none() {
                                    "Write-only"
                                } else {
                                    "Read-only"
                                };
                                return err(
                                    format!(
                                        "{prefix} virtual property {cn}::${pname} must not specify asymmetric visibility"
                                    ),
                                    p.hooks
                                        .as_ref()
                                        .and_then(|h| h.last())
                                        .map_or(self.line, |h| h.line),
                                );
                            }
                        }
                        props.push(PropDecl {
                            name: ZStr::from_slice(&p.name),
                            flags: pflags,
                            ty: td.clone(),
                            default,
                            hooks,
                            attrs: prop_attrs,
                            doc: prop_doc.clone(),
                            line: self.line,
                        });
                    }
                    self.cur_hook_prop = saved_hook_prop;
                }
                Member::Consts {
                    attrs,
                    modifiers,
                    ty,
                    consts: cs,
                } => {
                    check_modifiers(modifiers)?;
                    let mut flags = modifiers_to_flags(modifiers);
                    if flags & acc::PPP_MASK == 0 {
                        flags |= acc::PUBLIC;
                    }
                    if modifiers.is_static {
                        return err("Cannot use 'static' as constant modifier", self.line);
                    }
                    if modifiers.is_abstract {
                        return err("Cannot use 'abstract' as constant modifier", self.line);
                    }
                    if modifiers.readonly {
                        return err("Cannot use 'readonly' as constant modifier", self.line);
                    }
                    if c.kind == ClassKind::Interface && flags & acc::PPP_MASK != acc::PUBLIC {
                        // reported on the declaration's line
                        let at = cs.first().map_or(self.line, |k| k.value.line);
                        return err(
                            format!(
                                "Access type for interface constant {cn}::{} must be public",
                                String::from_utf8_lossy(&cs[0].name)
                            ),
                            at,
                        );
                    }
                    // reported on the first constant's line
                    let at = cs.first().map_or(self.line, |k| k.value.line);
                    self.line = at;
                    let attrs = self.compile_attrs(attrs, target::CLASS_CONST, at)?;
                    let td = match ty {
                        Some(t) => {
                            let td = self.compile_type(t, false, self.line)?.0;
                            if !td.is_mixed()
                                && td.mask & (mask::CALLABLE | mask::VOID | mask::NEVER) != 0
                            {
                                return err(
                                    format!(
                                        "Class constant {cn}::{} cannot have type {}",
                                        String::from_utf8_lossy(&cs[0].name),
                                        td.to_string_plain()
                                    ),
                                    at,
                                );
                            }
                            Some(td)
                        }
                        None => None,
                    };
                    for k in cs {
                        let kname = String::from_utf8_lossy(&k.name).into_owned();
                        if k.name.eq_ignore_ascii_case(b"class") {
                            return err(
                                "A class constant must not be called 'class'; it is reserved for class name fetching",
                                self.line,
                            );
                        }
                        if consts
                            .iter()
                            .any(|x| x.name.as_bytes() == k.name.as_slice())
                            || cases.iter().any(|x| x.name.as_bytes() == k.name.as_slice())
                        {
                            return err(
                                format!("Cannot redefine class constant {cn}::{kname}"),
                                self.line,
                            );
                        }
                        if flags & acc::PRIVATE != 0 && flags & acc::FINAL != 0 {
                            return err(
                                format!(
                                    "Private constant {cn}::{kname} cannot be final as it is not visible to other classes"
                                ),
                                self.line,
                            );
                        }
                        let mut e = self.compile_const_expr_ex(&k.value, false)?;
                        if let Some(text) = class_literal_string(&e) {
                            e = CExpr::Lit(Zval::Str(text));
                        }
                        // `is_valid_default_value`: an int initializer of
                        // a float constant is converted in place
                        if let (Some(t), CExpr::Lit(Zval::Long(l))) = (&td, &e)
                            && t.mask & mask::DOUBLE != 0
                            && t.mask & mask::LONG == 0
                        {
                            e = CExpr::Lit(Zval::Double(*l as f64));
                        }
                        if let (Some(t), CExpr::Lit(v)) = (&td, &e)
                            && !default_valid_for(t, v)
                        {
                            return err(
                                format!(
                                    "Cannot use {} as value for class constant {cn}::{kname} of type {}",
                                    lit_type_name(v),
                                    t.to_string_plain()
                                ),
                                k.value.line,
                            );
                        }
                        // `#[\Deprecated]` marks the constant deprecated
                        let flags = if attrs
                            .iter()
                            .any(|a| a.name.eq_ignore_ascii_case(b"Deprecated"))
                        {
                            flags | acc::DEPRECATED
                        } else {
                            flags
                        };
                        consts.push(ConstDecl {
                            name: ZStr::from_slice(&k.name),
                            expr: e,
                            flags,
                            ty: td.clone(),
                            attrs: attrs.clone(),
                            doc: k.doc.as_ref().map(|d| ZStr::from_slice(d)),
                            line: self.line,
                        });
                    }
                }
                Member::Method(m) => {
                    if methods.iter().any(|f| f.name.eq_ignore_ascii_case(&m.name)) {
                        return err(
                            format!(
                                "Cannot redeclare {cn}::{}()",
                                String::from_utf8_lossy(&m.name)
                            ),
                            m.line,
                        );
                    }
                    let mut promoted = Vec::new();
                    let f = self.compile_method(m, c, cname, &mut promoted)?;
                    for p in promoted {
                        if props.iter().any(|x| x.name == p.name) {
                            return err(
                                format!("Cannot redeclare {cn}::${}", p.name.to_string_lossy()),
                                m.line,
                            );
                        }
                        props.push(p);
                    }
                    methods.push(f);
                }
                Member::UseTrait {
                    traits: ts,
                    adaptations,
                    line: use_line,
                } => {
                    if c.kind == ClassKind::Interface {
                        return err(
                            format!(
                                "Cannot use traits inside of interfaces. {} is used in {cn}",
                                String::from_utf8_lossy(&ts[0].text)
                            ),
                            *use_line,
                        );
                    }
                    for t in ts {
                        if let NameKind::Unqualified = t.kind
                            && Self::is_special_class(&t.text.to_ascii_lowercase())
                        {
                            return err(
                                format!(
                                    "Cannot use \"{}\" as trait name, as it is reserved",
                                    String::from_utf8_lossy(&t.text)
                                ),
                                *use_line,
                            );
                        }
                        traits.push(self.resolve_class_name(t, *use_line)?);
                    }
                    for a in adaptations {
                        match a {
                            php_ast::TraitAdaptation::Precedence {
                                trait_name,
                                method,
                                instead_of,
                                ..
                            } => {
                                // `resolve_const_class_name_reference`:
                                // self/parent/static are not trait names
                                for n in std::iter::once(trait_name).chain(instead_of.iter()) {
                                    if let NameKind::Unqualified = n.kind
                                        && Self::is_special_class(&n.text.to_ascii_lowercase())
                                    {
                                        return err(
                                            format!(
                                                "Cannot use \"{}\" as trait name, as it is reserved",
                                                String::from_utf8_lossy(&n.text)
                                            ),
                                            *use_line,
                                        );
                                    }
                                }
                                let tn = self.resolve_class_name(trait_name, *use_line)?;
                                let mut io = Vec::new();
                                for x in instead_of {
                                    io.push(self.resolve_class_name(x, *use_line)?);
                                }
                                rules.push(TraitRule::Precedence {
                                    trait_name: tn,
                                    method: ZStr::from_slice(method),
                                    instead_of: io,
                                });
                            }
                            php_ast::TraitAdaptation::Alias {
                                trait_name,
                                method,
                                modifiers,
                                alias,
                                ..
                            } => {
                                if let Some(t) = trait_name
                                    && let NameKind::Unqualified = t.kind
                                    && Self::is_special_class(&t.text.to_ascii_lowercase())
                                {
                                    return err(
                                        format!(
                                            "Cannot use \"{}\" as trait name, as it is reserved",
                                            String::from_utf8_lossy(&t.text)
                                        ),
                                        *use_line,
                                    );
                                }
                                let tn = match trait_name {
                                    Some(t) => Some(self.resolve_class_name(t, *use_line)?),
                                    None => None,
                                };
                                check_modifiers(modifiers)?;
                                let fl = modifiers_to_flags(modifiers);
                                if fl & acc::STATIC != 0 {
                                    return err(
                                        "Cannot use \"static\" as method modifier in trait alias",
                                        *use_line,
                                    );
                                }
                                if fl & acc::ABSTRACT != 0 {
                                    return err(
                                        "Cannot use \"abstract\" as method modifier in trait alias",
                                        *use_line,
                                    );
                                }
                                if fl & acc::FINAL != 0 && false {
                                    return err("Cannot use 'final' as method modifier", self.line);
                                }
                                if let Some(al) = alias {
                                    let lc = al.to_ascii_lowercase();
                                    let reserved = ["list", "array"];
                                    let _ = reserved;
                                    let _ = lc;
                                }
                                rules.push(TraitRule::Alias {
                                    trait_name: tn,
                                    method: ZStr::from_slice(method),
                                    flags: fl,
                                    alias: alias.as_ref().map(|a| ZStr::from_slice(a)),
                                });
                            }
                        }
                    }
                }
                Member::EnumCase {
                    attrs,
                    doc,
                    name,
                    value,
                    line: case_line,
                    ..
                } => {
                    if c.kind != ClassKind::Enum {
                        return err("Case can only be used in enums", *case_line);
                    }
                    let kname = String::from_utf8_lossy(name).into_owned();
                    if consts.iter().any(|x| x.name.as_bytes() == name.as_slice())
                        || cases.iter().any(|x| x.name.as_bytes() == name.as_slice())
                    {
                        return err(
                            format!("Cannot redefine class constant {cn}::{kname}"),
                            *case_line,
                        );
                    }
                    let attrs = self.compile_attrs(attrs, target::CLASS_CONST, *case_line)?;
                    let v = match value {
                        Some(v) => {
                            if c.backing_type.is_none() {
                                return err(
                                    format!(
                                        "Case {kname} of non-backed enum {cn} must not have a value"
                                    ),
                                    *case_line,
                                );
                            }
                            // type/duplicate checks run when the backed table
                            // is built (`enum_build_backed_enum_table`)
                            Some(self.compile_const_expr_ex(v, false)?)
                        }
                        None => {
                            if c.backing_type.is_some() {
                                return err(
                                    format!("Case {kname} of backed enum {cn} must have a value"),
                                    *case_line,
                                );
                            }
                            None
                        }
                    };
                    cases.push(CaseDecl {
                        name: ZStr::from_slice(name),
                        value: v,
                        attrs,
                        doc: doc.as_ref().map(|d| ZStr::from_slice(d)),
                        line: self.line,
                    });
                }
            }
        }
        if c.kind == ClassKind::Enum {
            for m in &methods {
                let lc = m.name.to_ascii_lowercase();
                let forbidden: &[&[u8]] = &[
                    b"__construct",
                    b"__destruct",
                    b"__clone",
                    b"__get",
                    b"__set",
                    b"__unset",
                    b"__isset",
                    b"__tostring",
                    b"__debuginfo",
                    b"__serialize",
                    b"__unserialize",
                    b"__sleep",
                    b"__wakeup",
                    b"__set_state",
                ];
                if forbidden.contains(&lc.as_bytes()) {
                    // `enum_new` reports this at the class's own line
                    return err(
                        format!(
                            "Enum {cn} cannot include magic method {}",
                            m.name.to_string_lossy()
                        ),
                        decl_line,
                    );
                }
            }
        }
        Ok((consts, props, methods, cases, traits, rules))
    }

    pub(crate) fn compile_anon_class(&mut self, decl: &AstClass) -> CResult<Operand> {
        Ok(self.compile_class_decl(decl, false)?.unwrap())
    }
}

fn kind_word(k: ClassKind) -> &'static str {
    match k {
        ClassKind::Class => "class",
        ClassKind::Interface => "interface",
        ClassKind::Trait => "trait",
        ClassKind::Enum => "enum",
    }
}

/// `ATTRIBUTE_TARGET_*` flags of the internal attributes
/// (`internal_attribute_get`; none of them is repeatable).
fn internal_attr_flags(name: &ZStr) -> Option<u32> {
    use target::*;
    Some(match name.to_ascii_lowercase().as_bytes() {
        b"attribute" | b"allowdynamicproperties" => CLASS,
        b"returntypewillchange" => METHOD,
        b"sensitiveparameter" => PARAMETER,
        b"override" => METHOD | PROPERTY,
        b"deprecated" => METHOD | FUNCTION | CLASS_CONST | CONST | CLASS,
        b"nodiscard" => METHOD | FUNCTION,
        b"delayedtargetvalidation" => 127,
        _ => return None,
    })
}

fn attrs_flags(attrs: &[AttrDecl]) -> u32 {
    let mut f = 0;
    for a in attrs {
        let lc = a.name.to_ascii_lowercase();
        match lc.as_bytes() {
            b"deprecated" => f |= acc::DEPRECATED,
            b"nodiscard" => f |= acc::NODISCARD,
            b"override" => f |= acc::OVERRIDE,
            _ => {}
        }
    }
    f
}

/// `get_type_by_const` for literal default values.
fn lit_type_name(v: &Zval) -> &'static str {
    match v {
        Zval::Null => "null",
        Zval::Bool(_) => "bool",
        Zval::Long(_) => "int",
        Zval::Double(_) => "float",
        Zval::Str(_) => "string",
        Zval::Arr(_) => "array",
        _ => "object",
    }
}

/// `is_valid_default_value`.
fn default_valid_for(t: &TypeDecl, v: &Zval) -> bool {
    if t.is_mixed() {
        return true;
    }
    let m = t.mask;
    match v {
        Zval::Null => m & mask::NULL != 0,
        Zval::Bool(true) => m & mask::TRUE != 0,
        Zval::Bool(false) => m & mask::FALSE != 0,
        Zval::Long(_) => m & (mask::LONG | mask::DOUBLE) != 0,
        Zval::Double(_) => m & mask::DOUBLE != 0,
        Zval::Str(_) => m & mask::STRING != 0,
        Zval::Arr(_) => m & mask::ARRAY != 0,
        _ => true,
    }
}
