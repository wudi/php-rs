//! Method signature compatibility (`zend_do_perform_implementation_check`)
//! and declaration text (`zend_get_function_declaration`).

use crate::func::{Func, ParamInfo};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::vm::Vm;

fn class_name_of(vm: &mut Vm, n: &[u8]) -> Option<std::rc::Rc<crate::class::ClassEntry>> {
    vm.find_class_noload(n)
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
        });
        if !ok {
            return false;
        }
    }
    let _ = scope_b;
    for c in &a.classes {
        let ok = match c {
            TypeClass::Name(n) => {
                if bm & mask::OBJECT != 0 {
                    true
                } else {
                    let lc = n.to_ascii_lowercase();
                    let ace = class_name_of(vm, n);
                    b.classes.iter().any(|bc| match bc {
                        TypeClass::Name(bn) => {
                            if bn.eq_ignore_ascii_case(n) {
                                return true;
                            }
                            match &ace {
                                Some(ce) => ce.is_subclass_of_name(&bn.to_ascii_lowercase()),
                                None => false,
                            }
                        }
                        TypeClass::Inter(ns) => ns.iter().all(|x| {
                            x.eq_ignore_ascii_case(n)
                                || ace.as_ref().is_some_and(|ce| {
                                    ce.is_subclass_of_name(&x.to_ascii_lowercase())
                                })
                        }),
                    }) || (bm & mask::ITERABLE != 0
                        && ace
                            .as_ref()
                            .is_some_and(|ce| ce.is_subclass_of_name(b"traversable")))
                        || (bm & mask::CALLABLE != 0 && lc.as_bytes() == b"closure")
                        || (bm & mask::STATIC != 0 && false)
                }
            }
            TypeClass::Inter(ns) => {
                bm & mask::OBJECT != 0
                    || b.classes.iter().any(|bc| match bc {
                        TypeClass::Name(bn) => ns.iter().any(|n| {
                            n.eq_ignore_ascii_case(bn)
                                || class_name_of(vm, n).is_some_and(|ce| {
                                    ce.is_subclass_of_name(&bn.to_ascii_lowercase())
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
    /// Only a tentative (internal) return type is missing or incompatible:
    /// this deprecates instead of failing.
    Warning,
    Error,
}

/// Child method `c` compatible with parent prototype `p`?
pub fn compatible(vm: &mut Vm, c: &Func, p: &Func) -> Compat {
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
                if !subtype(vm, pt, ct, p.scope, c.scope) {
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
                if !subtype(vm, ct, pt, c.scope, p.scope) {
                    return if tentative {
                        Compat::Warning
                    } else {
                        Compat::Error
                    };
                }
            }
        }
    }
    Compat::Ok
}

fn type_text(t: &TypeDecl, scope: Option<u32>) -> String {
    let sc = scope.map(crate::class::class_by_id);
    let sn = sc.as_ref().map(|s| s.name.to_vec());
    let pn = sc
        .as_ref()
        .and_then(|s| s.parent.as_ref())
        .map(|p| p.name.to_vec());
    let _ = (&sn, &pn);
    t.to_string_resolved(None, None, None, true)
}

/// `zend_get_function_declaration`.
pub fn declaration(_vm: &mut Vm, f: &Func) -> String {
    let mut s = String::new();
    if let Some(id) = f.scope {
        s.push_str(&crate::class::class_by_id(id).name.to_string_lossy());
        s.push_str("::");
    }
    s.push_str(&f.name.to_string_lossy());
    s.push('(');
    for (i, p) in f.params.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        if let Some(t) = &p.ty {
            s.push_str(&type_text(t, f.scope));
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
        s.push_str(&type_text(t, f.scope));
    }
    s
}
