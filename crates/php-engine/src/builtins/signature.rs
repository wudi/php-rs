//! Method signature compatibility (`zend_do_perform_implementation_check`)
//! and declaration text (`zend_get_function_declaration`).

use crate::func::{Func, ParamInfo};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::Zval;

/// An unbound `self` in a signature (a trait's method, an unbound closure)
/// is resolved against the scope the check runs in (`fixup_trait_scope`).
fn resolve_self(t: &TypeDecl, scope: Option<u32>) -> TypeDecl {
    let Some(s) = scope else { return t.clone() };
    if !t
        .classes
        .iter()
        .any(|c| matches!(c, TypeClass::Name(n) if n.eq_ignore_ascii_case(b"self")))
    {
        return t.clone();
    }
    let ce = crate::class::class_by_id(s);
    let mut out = t.clone();
    for c in &mut out.classes {
        if let TypeClass::Name(n) = c
            && n.eq_ignore_ascii_case(b"self")
        {
            *n = ce.name.clone();
        }
    }
    out
}

fn class_name_of(vm: &mut Vm, n: &[u8]) -> Option<std::rc::Rc<crate::class::ClassEntry>> {
    // `lookup_class`: the inheritance check never autoloads, but it does see an
    // unlinked entry (ALLOW_UNLINKED) -- that is how a self-referential class
    // hierarchy compares against itself. An unknown class makes the verdict
    // UNRESOLVED and is autoloaded afterwards.
    vm.find_class_allow_unlinked(n)
}

/// `register_unresolved_classes`: remember every class name a signature could
/// not resolve, so linking the class autoloads it and re-checks.
pub fn register_unresolved_classes(vm: &mut Vm, t: &TypeDecl, scope: Option<u32>) {
    let t = resolve_self(t, scope);
    let mut names = Vec::new();
    for c in &t.classes {
        match c {
            TypeClass::Name(n) => names.push(n.clone()),
            TypeClass::Inter(ns) => names.extend(ns.iter().cloned()),
        }
    }
    for n in names {
        if n.eq_ignore_ascii_case(b"self")
            || n.eq_ignore_ascii_case(b"parent")
            || n.eq_ignore_ascii_case(b"static")
        {
            continue;
        }
        if vm.find_class_allow_unlinked(&n).is_none() && !vm.delayed_autoloads.contains(&n) {
            vm.delayed_autoloads.push(n);
        }
    }
}

/// The signature types of `f`, with `self`/`parent` resolved.
pub fn fn_types(f: &Func, scope: Option<u32>) -> Vec<TypeDecl> {
    let mut out = Vec::new();
    for p in &f.params {
        if let Some(t) = &p.ty {
            out.push(resolve_self(t, scope));
        }
    }
    if let Some(t) = &f.ret_type {
        out.push(resolve_self(t, scope));
    }
    out
}

/// The class an `Unresolved` check could not load, child signature first.
pub fn unresolved_name(
    vm: &mut Vm,
    c: &Func,
    c_scope: Option<u32>,
    p: &Func,
    p_scope: Option<u32>,
) -> Option<String> {
    let c_scope = fixup_scope(c, c_scope);
    let p_scope = fixup_scope(p, p_scope);
    let ty = c
        .params
        .iter()
        .map(|x| &x.ty)
        .chain(std::iter::once(&c.ret_type))
        .chain(p.params.iter().map(|x| &x.ty))
        .chain(std::iter::once(&p.ret_type));
    for (i, t) in ty.enumerate() {
        let Some(t) = t else { continue };
        let scope = if i < c.params.len() + 1 {
            c_scope
        } else {
            p_scope
        };
        let t = resolve_self(t, scope);
        for cl in &t.classes {
            if let TypeClass::Name(n) = cl
                && !n.eq_ignore_ascii_case(b"self")
                && !n.eq_ignore_ascii_case(b"parent")
                && !n.eq_ignore_ascii_case(b"static")
                && class_name_of(vm, n).is_none()
            {
                return Some(n.to_string_lossy());
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Covariance {
    Ok,
    Error,
    Unresolved,
}

fn resolve_type_name(n: &[u8], scope: Option<u32>) -> Vec<u8> {
    let lc = n.to_ascii_lowercase();
    if let Some(id) = scope {
        let ce = crate::class::class_by_id(id);
        if lc == b"self" {
            return ce.name.as_bytes().to_vec();
        }
        if lc == b"parent"
            && let Some(parent) = &ce.parent
        {
            return parent.name.as_bytes().to_vec();
        }
    }
    n.to_vec()
}

fn type_members(t: &TypeDecl, scope: Option<u32>) -> Vec<(Vec<u8>, Vec<Vec<u8>>)> {
    let mut out = Vec::new();
    for c in &t.classes {
        match c {
            TypeClass::Name(n) => out.push((resolve_type_name(n, scope), Vec::new())),
            TypeClass::Inter(ns) => {
                let mut it = ns.iter();
                let Some(first) = it.next() else { continue };
                out.push((
                    resolve_type_name(first, scope),
                    it.map(|n| resolve_type_name(n, scope)).collect(),
                ));
            }
        }
    }
    out
}

fn pure_intersection(t: &TypeDecl) -> bool {
    t.mask == 0 && t.classes.len() == 1 && matches!(t.classes[0], TypeClass::Inter(_))
}

fn unlinked_instanceof(
    vm: &mut Vm,
    ce: &std::rc::Rc<crate::class::ClassEntry>,
    proto: &crate::class::ClassEntry,
) -> bool {
    fn walk(
        vm: &mut Vm,
        ce: &std::rc::Rc<crate::class::ClassEntry>,
        proto: &crate::class::ClassEntry,
        depth: u32,
    ) -> bool {
        if ce.id == proto.id {
            return true;
        }
        if depth == 0 {
            return false;
        }
        if let Some(parent) = &ce.parent {
            if walk(vm, parent, proto, depth - 1) {
                return true;
            }
        } else if let Some(pname) = &ce.pending_parent
            && let Some(parent) = vm.find_class_allow_unlinked(pname)
            && walk(vm, &parent, proto, depth - 1)
        {
            return true;
        }
        ce.interfaces.iter().any(|i| walk(vm, i, proto, depth - 1))
    }
    walk(vm, ce, proto, 64)
}

fn instances(vm: &mut Vm, child: &[u8], parent: &[u8]) -> Covariance {
    if child.eq_ignore_ascii_case(parent) {
        return Covariance::Ok;
    }
    let parent = parent.strip_prefix(b"\\").unwrap_or(parent);
    if parent.eq_ignore_ascii_case(b"Traversable")
        && vm
            .find_class_allow_unlinked(child)
            .is_some_and(|ce| ce.is_subclass_of_name(b"traversable"))
    {
        return Covariance::Ok;
    }
    match (
        vm.find_class_allow_unlinked(child),
        vm.find_class_allow_unlinked(parent),
    ) {
        (Some(c), Some(p))
            if unlinked_instanceof(vm, &c, &p) || c.is_subclass_of_name(p.lcname.as_bytes()) =>
        {
            // `is_subclass_of_name` also sees `pending_parent` (a mid-link
            // child whose parent Rc is not installed yet, e.g. C extends B
            // while B's variance check asks whether C <: B).
            Covariance::Ok
        }
        // The class is visible but its parent has not linked yet. A negative
        // answer is not final until that dependency is loaded.
        (Some(c), Some(_)) if c.pending_parent.is_some() => Covariance::Unresolved,
        (Some(_), Some(_)) => Covariance::Error,
        _ => Covariance::Unresolved,
    }
}

fn intersection_subtype_of_class(vm: &mut Vm, child: &[Vec<u8>], parent: &[u8]) -> Covariance {
    let mut unresolved = false;
    for name in child {
        if let Some(ce) = vm.find_class_allow_unlinked(name)
            && ce.is_subclass_of_name(&parent.to_ascii_lowercase())
        {
            return Covariance::Ok;
        }
        match instances(vm, name, parent) {
            Covariance::Ok => return Covariance::Ok,
            Covariance::Unresolved => unresolved = true,
            Covariance::Error => {}
        }
    }
    if unresolved {
        Covariance::Unresolved
    } else {
        Covariance::Error
    }
}

fn intersection_subtype_of_type(
    vm: &mut Vm,
    child: &[Vec<u8>],
    parent: &TypeDecl,
    parent_scope: Option<u32>,
) -> Covariance {
    let parent_is_intersection = pure_intersection(parent);
    let mut unresolved = false;
    if parent.mask & mask::ITERABLE != 0 {
        match intersection_subtype_of_class(vm, child, b"Traversable") {
            Covariance::Ok => return Covariance::Ok,
            Covariance::Unresolved => unresolved = true,
            Covariance::Error => {}
        }
    }
    if parent.mask & mask::OBJECT != 0 {
        for name in child {
            match vm.find_class_allow_unlinked(name) {
                Some(_) => return Covariance::Ok,
                None => unresolved = true,
            }
        }
    }
    for member in &parent.classes {
        let status = match member {
            TypeClass::Name(n) => {
                intersection_subtype_of_class(vm, child, &resolve_type_name(n, parent_scope))
            }
            TypeClass::Inter(names) => {
                let mut result = Covariance::Ok;
                for n in names {
                    match intersection_subtype_of_class(
                        vm,
                        child,
                        &resolve_type_name(n, parent_scope),
                    ) {
                        Covariance::Error => {
                            result = Covariance::Error;
                            break;
                        }
                        Covariance::Unresolved => result = Covariance::Unresolved,
                        Covariance::Ok => {}
                    }
                }
                result
            }
        };
        if parent_is_intersection && status == Covariance::Error {
            return Covariance::Error;
        }
        if !parent_is_intersection && status == Covariance::Ok {
            return Covariance::Ok;
        }
        if status == Covariance::Unresolved {
            unresolved = true;
        }
    }
    if unresolved {
        Covariance::Unresolved
    } else if parent_is_intersection {
        Covariance::Ok
    } else {
        Covariance::Error
    }
}

fn member_subtype_of_type(
    vm: &mut Vm,
    first: &[u8],
    extra: &[Vec<u8>],
    child_scope: Option<u32>,
    parent: &TypeDecl,
    parent_scope: Option<u32>,
) -> Covariance {
    let parent_is_intersection = pure_intersection(parent);
    let mut unresolved = false;
    let mut child_ce = None;

    if parent.mask & mask::OBJECT != 0 && !extra.is_empty() {
        if std::iter::once(first)
            .chain(extra.iter().map(Vec::as_slice))
            .any(|name| vm.find_class_allow_unlinked(name).is_some())
        {
            return Covariance::Ok;
        }
        unresolved = true;
    } else if parent.mask & (mask::OBJECT | mask::CALLABLE) != 0 {
        child_ce = vm.find_class_allow_unlinked(first);
        match &child_ce {
            Some(_) if parent.mask & mask::OBJECT != 0 => return Covariance::Ok,
            Some(ce) if parent.mask & mask::CALLABLE != 0 && ce.lcname.as_bytes() == b"closure" => {
                return Covariance::Ok;
            }
            Some(_) => {}
            None => unresolved = true,
        }
    }
    if parent.mask & mask::STATIC != 0
        && let Some(id) = child_scope
    {
        let scope = crate::class::class_by_id(id);
        if scope.flags & crate::class::cflags::FINAL != 0 {
            let ce = child_ce
                .clone()
                .or_else(|| vm.find_class_allow_unlinked(first));
            match ce {
                Some(ce) if ce.id == scope.id => return Covariance::Ok,
                Some(_) => {}
                None => unresolved = true,
            }
        }
    }
    if parent.mask & mask::ITERABLE != 0 {
        let mut names = vec![first.to_vec()];
        names.extend(extra.iter().cloned());
        match intersection_subtype_of_class(vm, &names, b"Traversable") {
            Covariance::Ok => return Covariance::Ok,
            Covariance::Unresolved => unresolved = true,
            Covariance::Error => {}
        }
    }
    if parent.classes.is_empty() {
        return if unresolved {
            Covariance::Unresolved
        } else {
            Covariance::Error
        };
    }

    for member in &parent.classes {
        let status = match member {
            TypeClass::Inter(names) => {
                let mut child_names = vec![first.to_vec()];
                child_names.extend(extra.iter().cloned());
                let mut result = Covariance::Ok;
                for n in names {
                    match intersection_subtype_of_class(
                        vm,
                        &child_names,
                        &resolve_type_name(n, parent_scope),
                    ) {
                        Covariance::Error => {
                            result = Covariance::Error;
                            break;
                        }
                        Covariance::Unresolved => result = Covariance::Unresolved,
                        Covariance::Ok => {}
                    }
                }
                result
            }
            TypeClass::Name(n) => {
                let parent_name = resolve_type_name(n, parent_scope);
                if extra.is_empty() {
                    instances(vm, first, &parent_name)
                } else {
                    let mut names = vec![first.to_vec()];
                    names.extend(extra.iter().cloned());
                    intersection_subtype_of_class(vm, &names, &parent_name)
                }
            }
        };
        if parent_is_intersection && status == Covariance::Error {
            return Covariance::Error;
        }
        if !parent_is_intersection && status == Covariance::Ok {
            return Covariance::Ok;
        }
        if status == Covariance::Unresolved {
            unresolved = true;
        }
    }
    if unresolved {
        Covariance::Unresolved
    } else if parent_is_intersection {
        Covariance::Ok
    } else {
        Covariance::Error
    }
}

/// `iterable` is the alias `Traversable|array` (`MAY_BE_ITERABLE`). Expand it
/// before the mask/class comparison so `iterable` and `array|Traversable` are
/// invariant equals for property types.
fn expand_iterable(t: &TypeDecl) -> TypeDecl {
    if t.mask & mask::ITERABLE == 0 {
        return t.clone();
    }
    let mut out = t.clone();
    out.mask = (out.mask & !mask::ITERABLE) | mask::ARRAY;
    let has_traversable = out.classes.iter().any(|c| match c {
        TypeClass::Name(n) => n.eq_ignore_ascii_case(b"Traversable"),
        TypeClass::Inter(ns) => ns.iter().any(|n| n.eq_ignore_ascii_case(b"Traversable")),
    });
    if !has_traversable {
        out.classes
            .push(TypeClass::Name(crate::zval::ZStr::from_slice(
                b"Traversable",
            )));
    }
    out
}

/// `zend_perform_covariant_type_check`: builtin bits may be removed but not
/// added, and class unions/intersections use their respective quantifiers.
fn covariant(
    vm: &mut Vm,
    child: &TypeDecl,
    child_scope: Option<u32>,
    parent: &TypeDecl,
    parent_scope: Option<u32>,
) -> Covariance {
    let child = expand_iterable(child);
    let parent = expand_iterable(parent);
    let child = &child;
    let parent = &parent;
    if parent.is_mixed() && child.mask & mask::VOID == 0 {
        return Covariance::Ok;
    }
    let mut added = child.mask & !parent.mask;
    if added & mask::STATIC != 0 {
        let accepts_self = parent.mask & mask::OBJECT != 0
            || type_members(parent, parent_scope).iter().any(|(name, _)| {
                child_scope.is_some_and(|id| {
                    crate::class::class_by_id(id).is_subclass_of_name(&name.to_ascii_lowercase())
                })
            });
        if accepts_self {
            added &= !mask::STATIC;
        }
    }
    if added == mask::NEVER {
        return Covariance::Ok;
    }
    if added != 0 {
        return Covariance::Error;
    }

    if pure_intersection(child) {
        let names = child
            .classes
            .iter()
            .flat_map(|c| match c {
                TypeClass::Inter(names) => names
                    .iter()
                    .map(|n| resolve_type_name(n, child_scope))
                    .collect(),
                TypeClass::Name(_) => Vec::new(),
            })
            .collect::<Vec<_>>();
        return intersection_subtype_of_type(vm, &names, parent, parent_scope);
    }

    let mut result = Covariance::Ok;
    for (first, extra) in type_members(child, child_scope) {
        match member_subtype_of_type(vm, &first, &extra, child_scope, parent, parent_scope) {
            Covariance::Ok => {}
            Covariance::Error => return Covariance::Error,
            Covariance::Unresolved => result = Covariance::Unresolved,
        }
    }
    result
}

pub fn covariant_check(
    vm: &mut Vm,
    child: &TypeDecl,
    child_scope: Option<u32>,
    parent: &TypeDecl,
    parent_scope: Option<u32>,
) -> Compat {
    match covariant(vm, child, child_scope, parent, parent_scope) {
        Covariance::Ok => Compat::Ok,
        Covariance::Error => Compat::Error,
        Covariance::Unresolved => {
            register_unresolved_classes(vm, child, child_scope);
            register_unresolved_classes(vm, parent, parent_scope);
            Compat::Unresolved
        }
    }
}

/// Result of `zend_do_perform_implementation_check`.
#[derive(Clone, Copy, PartialEq)]
pub enum Compat {
    Ok,
    /// A class named in either signature is not loaded yet
    /// (`INHERITANCE_UNRESOLVED`): the check waits until it is.
    Unresolved,
    /// Only a tentative (internal) return type is missing or incompatible:
    /// this deprecates instead of failing.
    Warning,
    Error,
}

/// `fixup_trait_scope`: `self` in a trait's signature is the using class.
fn fixup_scope(f: &Func, scope: Option<u32>) -> Option<u32> {
    match scope {
        Some(s) if crate::class::class_by_id(s).is_trait() => f.scope,
        _ => scope,
    }
}

/// Child method `c` compatible with parent prototype `p`?
pub fn compatible(vm: &mut Vm, c: &Func, p: &Func) -> Compat {
    compatible_scoped(vm, c, c.scope, p, p.scope)
}

/// Child method `c` compatible with parent prototype `p`, with the scopes the
/// inheritance check resolves `self`/`parent` against.
pub fn compatible_scoped(
    vm: &mut Vm,
    c: &Func,
    c_scope: Option<u32>,
    p: &Func,
    p_scope: Option<u32>,
) -> Compat {
    let c_scope = fixup_scope(c, c_scope);
    let p_scope = fixup_scope(p, p_scope);
    if c.required > p.required {
        return Compat::Error;
    }
    if p.returns_ref() && !c.returns_ref() {
        return Compat::Error;
    }
    // "The variadic argument is not included in the stored argument count",
    // but it still takes part in the comparison
    let pn = p.params.len();
    let cn = c.params.len();
    if !c.is_variadic() && pn > cn {
        return Compat::Error;
    }
    if p.is_variadic() && !c.is_variadic() {
        return Compat::Error;
    }
    let max = pn.max(cn);
    let mut status = Compat::Ok;
    for i in 0..max {
        let pp: Option<&ParamInfo> = p.params.get(i).or_else(|| {
            if p.is_variadic() {
                p.params.last()
            } else {
                None
            }
        });
        let cp: Option<&ParamInfo> = c.params.get(i).or_else(|| {
            if c.is_variadic() {
                c.params.last()
            } else {
                None
            }
        });
        let Some(pp) = pp else {
            // a new (optional) argument has been added, which is fine
            continue;
        };
        let Some(cp) = cp else {
            // an argument has been removed
            return Compat::Error;
        };
        if pp.by_ref != cp.by_ref {
            return Compat::Error;
        }
        // contravariant parameter types
        match (&cp.ty, &pp.ty) {
            (None, _) => {}
            (Some(ct), None) => {
                if !ct.is_mixed() {
                    return Compat::Error;
                }
            }
            (Some(ct), Some(pt)) => {
                match covariant(vm, pt, p_scope, ct, c_scope) {
                    Covariance::Ok => {}
                    Covariance::Error => return Compat::Error,
                    Covariance::Unresolved => {
                        // `INHERITANCE_UNRESOLVED` does not stop the check: the
                        // remaining parameters and return type still register
                        // their variance dependencies.
                        register_unresolved_classes(vm, pt, p_scope);
                        register_unresolved_classes(vm, ct, c_scope);
                        status = Compat::Unresolved;
                    }
                }
            }
        }
    }
    // covariant return types: dropping or narrowing a tentative one deprecates
    if let Some(pt) = &p.ret_type {
        let tentative = p.is_tentative_return();
        match &c.ret_type {
            None => {
                return if tentative {
                    Compat::Warning
                } else {
                    Compat::Error
                };
            }
            Some(ct) => match covariant(vm, ct, c_scope, pt, p_scope) {
                Covariance::Ok => {}
                Covariance::Unresolved => {
                    register_unresolved_classes(vm, ct, c_scope);
                    register_unresolved_classes(vm, pt, p_scope);
                    return Compat::Unresolved;
                }
                Covariance::Error => {
                    return if tentative {
                        Compat::Warning
                    } else {
                        Compat::Error
                    };
                }
            },
        }
    }
    status
}

fn type_text(t: &TypeDecl, scope: Option<u32>) -> String {
    let sc = scope.map(crate::class::class_by_id);
    let sn = sc.as_ref().map(|s| s.name.to_vec());
    let pn = sc
        .as_ref()
        .and_then(|s| s.parent.as_ref())
        .map(|p| p.name.to_vec());
    t.to_string_resolved(sn.as_deref(), pn.as_deref(), None, false)
}

/// `zend_get_function_declaration`: `self`/`parent` resolved against the
/// declaring class, as the inheritance checks report them.
pub fn declaration_resolved(f: &Func) -> String {
    declaration_for_scope(f, f.scope)
}

/// The same, with an explicit scope for a trait's `self`/`parent`.
pub fn declaration_for_scope(f: &Func, scope: Option<u32>) -> String {
    let sc = fixup_scope(f, scope).map(crate::class::class_by_id);
    let sn = sc.as_ref().map(|s| s.name.to_vec());
    let pn = sc
        .as_ref()
        .and_then(|s| s.parent.as_ref())
        .map(|p| p.name.to_vec());
    let text = |t: &TypeDecl| t.to_string_resolved(sn.as_deref(), pn.as_deref(), None, false);
    declaration_with(f, &text)
}

/// `zend_get_function_declaration`.
pub fn declaration(_vm: &mut Vm, f: &Func) -> String {
    declaration_with(f, &|t| type_text(t, f.scope))
}

fn declaration_with(f: &Func, text: &dyn Fn(&TypeDecl) -> String) -> String {
    let mut s = String::new();
    if f.returns_ref() {
        s.push_str("& ");
    }
    if let Some(id) = f.scope {
        s.push_str(&crate::class::class_by_id(id).name.c_str());
        s.push_str("::");
    }
    s.push_str(&f.name.to_string_lossy());
    s.push('(');
    let required = f.required as usize;
    for (i, p) in f.params.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        if let Some(t) = &p.ty {
            s.push_str(&text(t));
            s.push(' ');
        }
        if p.by_ref {
            s.push('&');
        }
        if p.variadic {
            s.push_str("...");
        }
        s.push('$');
        s.push_str(&p.name.to_string_lossy());
        // Zend prints a default only from the first optional parameter on; a
        // required parameter after an optional one keeps the earlier default
        // hidden (`function m($a = NULL, $n)`).
        if i >= required && !p.variadic {
            s.push_str(" = ");
            s.push_str(&param_default_text(p));
        }
    }
    s.push(')');
    if let Some(t) = &f.ret_type {
        s.push_str(": ");
        s.push_str(&text(t));
    }
    s
}

/// `zend_get_function_declaration`'s default rendering: for a user function it
/// reads the RECV_INIT constant (so `self::class` prints its folded string and
/// an unvaluable expression prints `<expression>`), not the source text.
fn param_default_text(p: &ParamInfo) -> String {
    use crate::constexpr::CExpr;
    let Some(c) = &p.default else {
        return p
            .default_text
            .clone()
            .unwrap_or_else(|| "<default>".to_string());
    };
    match c {
        CExpr::Lit(v) => literal_default_text(v),
        CExpr::Const { name, .. } => name.to_string_lossy(),
        CExpr::ClassConst { src, name, .. } => match &**name {
            CExpr::Lit(Zval::Str(n)) => {
                format!("{}::{}", src.to_string_lossy(), n.to_string_lossy())
            }
            _ => "<expression>".to_string(),
        },
        _ => "<expression>".to_string(),
    }
}

fn literal_default_text(v: &Zval) -> String {
    match v {
        Zval::Bool(false) => "false".to_string(),
        Zval::Bool(true) => "true".to_string(),
        Zval::Null => "null".to_string(),
        Zval::Str(s) => {
            let b = s.as_bytes();
            let mut out = String::from("'");
            out.push_str(&String::from_utf8_lossy(&b[..b.len().min(10)]));
            if b.len() > 10 {
                out.push_str("...");
            }
            out.push('\'');
            out
        }
        Zval::Arr(a) => {
            if a.is_empty() {
                "[]".to_string()
            } else {
                "[...]".to_string()
            }
        }
        Zval::Long(l) => l.to_string(),
        Zval::Double(f) => crate::vm::fmt::format_double_prec(*f, 14),
        other => format!("{other:?}"),
    }
}
