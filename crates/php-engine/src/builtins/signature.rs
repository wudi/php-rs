//! Method signature compatibility (`zend_do_perform_implementation_check`)
//! and declaration text (`zend_get_function_declaration`).

use crate::func::{Func, ParamInfo};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::vm::Vm;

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

/// `zend_class_implements_interface`-style walk. A class mid-link is
/// registered with only its direct interfaces, so the transitive ones must be
/// looked up on the interface entries themselves.
fn is_subclass_of(vm: &mut Vm, ce: &std::rc::Rc<crate::class::ClassEntry>, lc: &[u8]) -> bool {
    if ce.is_subclass_of_name(lc) {
        return true;
    }
    // `unlinked_instanceof`: a parent that is still being linked only knows its
    // own parent by name, so look it up (`zend_lookup_class_ex` ALLOW_UNLINKED)
    let mut parent = ce.parent.clone();
    while let Some(p) = parent {
        if p.lcname.as_bytes() == lc {
            return true;
        }
        parent = match &p.parent {
            Some(pp) => Some(pp.clone()),
            None => {
                let _ = vm;
                None
            }
        };
    }
    let mut stack: Vec<std::rc::Rc<crate::class::ClassEntry>> = ce.interfaces.clone();
    let mut seen: Vec<u32> = Vec::new();
    while let Some(i) = stack.pop() {
        if seen.contains(&i.id) {
            continue;
        }
        seen.push(i.id);
        if i.lcname.as_bytes() == lc {
            return true;
        }
        stack.extend(i.interfaces.iter().cloned());
    }
    false
}

fn class_name_of(vm: &mut Vm, n: &[u8]) -> Option<std::rc::Rc<crate::class::ClassEntry>> {
    // `lookup_class`: the inheritance check never autoloads; an unknown class
    // makes the verdict UNRESOLVED and is autoloaded afterwards
    vm.find_class_noload(n)
}

/// `zend_do_perform_implementation_check` reports INHERITANCE_UNRESOLVED when a
/// class named in a signature cannot be loaded: the comparison needs its
/// ancestry, so the result is deferred (`perform_delayable_implementation_check`).
fn unresolved(vm: &mut Vm, t: &TypeDecl, scope: Option<u32>) -> bool {
    let t = resolve_self(t, scope);
    t.classes.iter().any(|c| match c {
        TypeClass::Name(n) => {
            !n.eq_ignore_ascii_case(b"self")
                && !n.eq_ignore_ascii_case(b"parent")
                && !n.eq_ignore_ascii_case(b"static")
                // `lookup_class` never autoloads: the name is registered as a
                // delayed autoload and the verdict becomes UNRESOLVED
                && vm.find_class_noload(n).is_none()
        }
        TypeClass::Inter(_) => false,
    })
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
        if vm.find_class_noload(&n).is_none() && !vm.delayed_autoloads.contains(&n) {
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

/// Is every value of type `a` also of type `b`? (best effort, unknown
/// classes compare by name)
fn subtype(
    vm: &mut Vm,
    a: &TypeDecl,
    b: &TypeDecl,
    scope_a: Option<u32>,
    scope_b: Option<u32>,
) -> bool {
    if b.is_mixed() {
        return true;
    }
    if a.is_mixed() {
        return false;
    }
    let a = &resolve_self(a, scope_a);
    let b = &resolve_self(b, scope_b);
    let bm = b.mask;
    let am = a.mask;
    // scalar bits
    let scalar = mask::NULL
        | mask::BOOL
        | mask::LONG
        | mask::DOUBLE
        | mask::STRING
        | mask::ARRAY
        | mask::VOID
        | mask::NEVER;
    if am & mask::NEVER != 0 {
        return true;
    }

    if am & scalar & !bm != 0 {
        // int is not a subtype of float for LSP
        return false;
    }
    if bm & mask::STATIC != 0 && bm & !(mask::STATIC | mask::NULL) == 0 && b.classes.is_empty() {
        // a `static` return type accepts whatever class the child names, as
        // long as it is the child's own scope or a subclass of it
        if am & mask::STATIC != 0 {
            return true;
        }
        return match scope_a {
            Some(p) => {
                let pe = crate::class::class_by_id(p);
                !a.classes.is_empty()
                    && a.classes.iter().all(|c| match c {
                        TypeClass::Name(n) => pe.is_subclass_of_name(&n.to_ascii_lowercase()),
                        TypeClass::Inter(_) => false,
                    })
            }
            None => false,
        };
    }
    if am & mask::ITERABLE != 0 && bm & (mask::ITERABLE) == 0 {
        // iterable = Traversable|array
        let has_trav = b
            .classes
            .iter()
            .any(|c| matches!(c, TypeClass::Name(n) if n.eq_ignore_ascii_case(b"traversable")));
        if !(has_trav && bm & mask::ARRAY != 0) {
            return false;
        }
    }
    if am & mask::CALLABLE != 0 && bm & mask::CALLABLE == 0 {
        return false;
    }
    if am & mask::OBJECT != 0 && bm & mask::OBJECT == 0 {
        return false;
    }
    if am & mask::STATIC != 0 && bm & (mask::STATIC | mask::OBJECT) == 0 {
        // static is a subtype of self/parent classes
        let ok = scope_a.is_some_and(|s| {
            let ce = crate::class::class_by_id(s);
            b.classes.iter().any(|c| matches!(c, TypeClass::Name(n) if ce.is_subclass_of_name(&n.to_ascii_lowercase())))
        }) || bm & mask::STATIC != 0;
        if !ok {
            return false;
        }
    }
    for c in &a.classes {
        let ok = match c {
            TypeClass::Name(n) => {
                if bm & mask::OBJECT != 0 {
                    // `zend_is_class_subtype_of_type`: `object` accepts any
                    // class, but the lookup still runs -- an unknown name
                    // makes the verdict UNRESOLVED (and autoloads it)
                    class_name_of(vm, n).is_some()
                } else {
                    let lc = n.to_ascii_lowercase();
                    let ace = class_name_of(vm, n);
                    b.classes.iter().any(|bc| match bc {
                        TypeClass::Name(bn) => {
                            if bn.eq_ignore_ascii_case(n) {
                                return true;
                            }
                            match &ace {
                                Some(ce) => is_subclass_of(vm, &ce, &bn.to_ascii_lowercase()),
                                None => false,
                            }
                        }
                        TypeClass::Inter(ns) => ns.iter().all(|x| {
                            x.eq_ignore_ascii_case(n)
                                || ace.as_ref().is_some_and(|ce| {
                                    is_subclass_of(vm, ce, &x.to_ascii_lowercase())
                                })
                        }),
                    }) || (bm & mask::ITERABLE != 0
                        && ace
                            .as_ref()
                            .is_some_and(|ce| ce.is_subclass_of_name(b"traversable")))
                        || (bm & mask::CALLABLE != 0 && lc.as_bytes() == b"closure")
                        || (bm & mask::STATIC != 0 && {
                            // a class in a `static|X` union covers `static`
                            scope_a.is_some_and(|s| {
                                let se = crate::class::class_by_id(s);
                                se.is_subclass_of_name(&lc)
                                    || b.classes.iter().any(|bc| match bc {
                                        TypeClass::Name(bn) => {
                                            se.is_subclass_of_name(&bn.to_ascii_lowercase())
                                        }
                                        TypeClass::Inter(_) => false,
                                    })
                            })
                        })
                }
            }
            TypeClass::Inter(ns) => {
                bm & mask::OBJECT != 0
                    || b.classes.iter().any(|bc| match bc {
                        TypeClass::Name(bn) => ns.iter().any(|n| {
                            n.eq_ignore_ascii_case(bn)
                                || class_name_of(vm, n).is_some_and(|ce| {
                                    is_subclass_of(vm, &ce, &bn.to_ascii_lowercase())
                                })
                        }),
                        TypeClass::Inter(bns) => bns
                            .iter()
                            .all(|bn| ns.iter().any(|n| n.eq_ignore_ascii_case(bn))),
                    })
            }
        };
        if !ok {
            return false;
        }
    }
    true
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
    let pn = p.num_params();
    let cn = c.num_params();
    if !c.is_variadic() && pn > cn {
        return Compat::Error;
    }
    if p.is_variadic() && !c.is_variadic() {
        return Compat::Error;
    }
    let max = pn.max(if p.is_variadic() { cn } else { pn });
    let mut status = Compat::Ok;
    for i in 0..max {
        let pp: Option<&ParamInfo> = p.params.get(i).filter(|x| !x.variadic).or_else(|| {
            if p.is_variadic() {
                p.params.last()
            } else {
                None
            }
        });
        let cp: Option<&ParamInfo> = c.params.get(i).filter(|x| !x.variadic).or_else(|| {
            if c.is_variadic() {
                c.params.last()
            } else {
                None
            }
        });
        let (Some(pp), Some(cp)) = (pp, cp) else {
            continue;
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
                if !subtype(vm, pt, ct, p_scope, c_scope) {
                    if unresolved(vm, pt, p_scope) || unresolved(vm, ct, c_scope) {
                        // `INHERITANCE_UNRESOLVED` does not stop the check: the
                        // remaining parameters and the return type still load
                        // their classes (zend_do_perform_implementation_check)
                        register_unresolved_classes(vm, pt, p_scope);
                        register_unresolved_classes(vm, ct, c_scope);
                        status = Compat::Unresolved;
                        continue;
                    }
                    return Compat::Error;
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
            Some(ct) => {
                if !subtype(vm, ct, pt, c_scope, p_scope) {
                    if unresolved(vm, ct, c_scope) || unresolved(vm, pt, p_scope) {
                        register_unresolved_classes(vm, ct, c_scope);
                        register_unresolved_classes(vm, pt, p_scope);
                        return Compat::Unresolved;
                    }
                    return if tentative {
                        Compat::Warning
                    } else {
                        Compat::Error
                    };
                }
            }
        }
    }
    status
}

fn type_text(t: &TypeDecl, scope: Option<u32>) -> String {
    let _ = scope;
    t.to_string_resolved(None, None, None, true)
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
    let text = |t: &TypeDecl| t.to_string_resolved(sn.as_deref(), pn.as_deref(), None, true);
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
        if let Some(d) = &p.default_text {
            s.push_str(" = ");
            let d = if d.len() > 10 && d.starts_with('\'') {
                format!("{}...'", &d[..10])
            } else {
                d.clone()
            };
            let d = if d.starts_with('[') && d.len() > 2 {
                "[...]".to_string()
            } else {
                d
            };
            s.push_str(&d);
        } else if p.default.is_some() {
            s.push_str(" = <default>");
        }
    }
    s.push(')');
    if let Some(t) = &f.ret_type {
        s.push_str(": ");
        s.push_str(&text(t));
    }
    s
}
