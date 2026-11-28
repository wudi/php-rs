//! Builtin declarations from php-src stubs, materialized lazily.

use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, acc};
use crate::vm::Vm;
use crate::zval::ZStr;

include!(concat!(env!("OUT_DIR"), "/stubs_gen.rs"));

pub fn func_stub(lcname: &[u8]) -> Option<&'static str> {
    let k = std::str::from_utf8(lcname).ok()?;
    FUNC_STUBS
        .binary_search_by(|(n, _)| (*n).cmp(k))
        .ok()
        .map(|i| FUNC_STUBS[i].1)
}

pub fn class_stub(lcname: &[u8]) -> Option<&'static str> {
    let k = std::str::from_utf8(lcname).ok()?;
    CLASS_STUBS
        .binary_search_by(|(n, _)| (*n).cmp(k))
        .ok()
        .map(|i| CLASS_STUBS[i].1)
}

/// The class a stub `@alias` name refers to (`Dom\DOMException`).
pub fn class_alias(lcname: &[u8]) -> Option<&'static str> {
    let k = std::str::from_utf8(lcname).ok()?;
    let i = CLASS_ALIASES.binary_search_by(|(n, _)| (*n).cmp(k)).ok()?;
    Some(CLASS_ALIASES[i].1)
}

/// Extension name a builtin class/function belongs to (`Core`, `standard`,
/// `Reflection`, ...), as `zend_module_entry.name` reports it.
pub fn module_name(lcname: &[u8]) -> Option<&'static str> {
    let k = std::str::from_utf8(lcname).ok()?;
    let i = MODULES.binary_search_by(|(n, _)| (*n).cmp(k)).ok()?;
    Some(MODULES[i].1)
}

/// Every extension module name present in the stub set (`ReflectionExtension`).
pub fn module_names() -> &'static [&'static str] {
    MODULE_NAMES
}

/// Extension a top-level stub constant belongs to.
pub fn const_module(name: &[u8]) -> Option<&'static str> {
    // CONST_MODULES keeps declaration order (ReflectionExtension listing), so
    // it is not sorted by name: scan it
    let k = std::str::from_utf8(name).ok()?;
    CONST_MODULES.iter().find(|(n, _)| *n == k).map(|(_, m)| *m)
}

/// Builtin classes in stub declaration order (the order `ReflectionExtension`
/// lists them in).
pub fn class_order() -> &'static [&'static str] {
    CLASS_ORDER
}

/// Builtin functions in stub declaration order (lowercase names).
pub fn func_order() -> &'static [&'static str] {
    FUNC_ORDER
}

/// Builtin constants in stub declaration order.
pub fn const_order() -> &'static [(&'static str, &'static str)] {
    CONST_MODULES
}

/// Classes whose stub docblock says `@not-serializable`.
pub fn is_not_serializable(lcname: &[u8]) -> bool {
    std::str::from_utf8(lcname).is_ok_and(|k| NOT_SERIALIZABLE.binary_search(&k).is_ok())
}

/// `(since, message)` of a top-level stub constant's `#[\Deprecated]`.
pub fn deprecated_const(name: &[u8]) -> Option<(&'static str, &'static str)> {
    let k = std::str::from_utf8(name).ok()?;
    let i = DEPRECATED_CONSTS
        .binary_search_by(|(n, _, _)| (*n).cmp(k))
        .ok()?;
    Some((DEPRECATED_CONSTS[i].1, DEPRECATED_CONSTS[i].2))
}

/// Classes whose stub docblock says `@strict-properties` (no dynamic properties).
pub fn is_strict_properties(lcname: &[u8]) -> bool {
    std::str::from_utf8(lcname).is_ok_and(|k| STRICT_PROPERTIES.binary_search(&k).is_ok())
}

/// Is `prop` of class `lcname` marked `@virtual` in the stub (no backing slot)?
/// The generated table is lowercased; stub property names are not.
pub fn is_virtual_prop(lcname: &[u8], prop: &[u8]) -> bool {
    let prop = prop.to_ascii_lowercase();
    std::str::from_utf8(lcname).is_ok_and(|k| {
        VIRTUAL_PROPS
            .binary_search_by(|(c, p)| (c.as_bytes(), p.as_bytes()).cmp(&(k.as_bytes(), &prop)))
            .is_ok()
    })
}

/// Build the Func for a builtin function from its stub signature.
/// `gen_stub.php` rewrites `iterable` in a stub signature to `Traversable|array`,
/// so a stub declares the union even though the .stub.php spells `iterable`.
pub(crate) fn expand_stub_type(t: &mut crate::types::TypeDecl) {
    use crate::types::{TypeClass, mask};
    if t.mask & mask::ITERABLE == 0 || !t.classes.is_empty() {
        return;
    }
    t.mask &= !mask::ITERABLE;
    t.mask |= mask::ARRAY;
    t.classes
        .push(TypeClass::Name(crate::zval::ZStr::from_slice(
            b"Traversable",
        )));
}

pub fn make_builtin_func(vm: &mut Vm, lcname: &[u8], handler: BuiltinFn) -> FuncRef {
    // `function exit` / `function die` is not a legal declaration (`exit` is
    // T_EXIT, not T_STRING), so the stub cannot be parsed. The signature is
    // `string|int $status = 0`.
    if matches!(lcname, b"exit" | b"die") {
        let mut p = crate::func::ParamInfo::new("status");
        p.default = Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0)));
        return FuncRef::new(Func {
            name: ZStr::from_slice(lcname),
            scope: None,
            flags: acc::USER_ARG_INFO,
            params: vec![p],
            required: 0,
            ret_type: None,
            body: FuncBody::Builtin(handler),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
    }
    if let Some(definition) = vm.extension_registry().function_declaration(lcname) {
        let mut function = crate::extension::declarations::compile_function(definition)
            .expect("validated native signature");
        if let Some(module) = vm
            .extension_registry()
            .function_owner(lcname)
            .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
            .and_then(|definition| definition.native)
        {
            if let Some(binding) = module.binding(None, definition.name) {
                FuncRef::make_mut(&mut function).body = FuncBody::Native(binding);
            }
        }
        return function;
    }

    // A host module may use a name from an unselected builtin module. Its
    // handler does not inherit the bundled php-src function's signature.
    let custom = vm
        .extension_registry()
        .function_owner(lcname)
        .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
        .is_some_and(|definition| !definition.is_builtin());
    if !custom && let Some(src) = func_stub(lcname) {
        let mut code = b"<?php ".to_vec();
        code.extend_from_slice(src.as_bytes());
        let debug = std::env::var("PHPRS_DEBUG").is_ok();
        match php_parser::parse(&code) {
            Ok(prog) => {
                let env = crate::vm::StubEnv;
                let _ = &vm;
                match crate::compile::compile(&env, &prog, b"", &code, false, true) {
                    Ok((cf, _)) => {
                        let f = cf
                            .functions
                            .into_iter()
                            .next()
                            .or_else(|| cf.main.funcs.first().cloned());
                        if let Some(f) = f {
                            let mut f = (*f).clone();
                            f.body = FuncBody::Builtin(handler);
                            for p in &mut f.params {
                                if let Some(t) = &mut p.ty {
                                    expand_stub_type(t);
                                }
                            }
                            if let Some(t) = &mut f.ret_type {
                                expand_stub_type(t);
                            }
                            // ZEND_SEND_PREFER_REF: Zend does not warn about a
                            // literal here (`array_multisort`/`extract` parse
                            // their by-ref args that way, and mysqli's
                            // bind_param/bind_result use `*`/`+` packing).
                            if matches!(lcname, b"array_multisort" | b"extract") {
                                for p in &mut f.params {
                                    p.prefer_ref = true;
                                }
                            }
                            // a variadic by-reference parameter is always ZPP's
                            // `*`/`+` packing, which does not warn on a literal
                            for p in &mut f.params {
                                if p.variadic && p.by_ref {
                                    p.prefer_ref = true;
                                }
                            }
                            if f.flags & acc::USER_ARG_INFO == 0
                                && !super::has_special_zpp(&f, None)
                            {
                                f.flags |= acc::FAST_ZPP;
                                if super::is_frameless_builtin(lcname) {
                                    f.flags |= acc::FRAMELESS;
                                }
                            }
                            return FuncRef::new(f);
                        }
                        if debug {
                            eprintln!(
                                "stub for {} declared no function",
                                String::from_utf8_lossy(lcname)
                            );
                        }
                    }
                    Err(e) if debug => eprintln!(
                        "stub compile error for {}: {}",
                        String::from_utf8_lossy(lcname),
                        e.msg
                    ),
                    Err(_) => {}
                }
            }
            Err(e) if debug => eprintln!(
                "stub parse error for {}: {}",
                String::from_utf8_lossy(lcname),
                e.message
            ),
            Err(_) => {}
        }
    }
    // no stub: accept anything
    FuncRef::new(Func {
        name: ZStr::from_slice(lcname),
        scope: None,
        flags: acc::USER_ARG_INFO | acc::VARIADIC,
        params: vec![crate::func::ParamInfo {
            variadic: true,
            ..crate::func::ParamInfo::new("args")
        }],
        required: 0,
        ret_type: None,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}
