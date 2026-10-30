p = 'crates/php-engine/src/builtins/var.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


# `debug_props` materialises the SimpleXML views the reference keeps in the
# object's property table (`sxe->properties`), so they must outlive the dump:
# SimpleXML trees are unbounded, so the whole per-call object-handle map is
# dropped once the outermost var_dump() finishes (see var_dump).
sub('''fn var_dump(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    for a in args.iter() {
        let v = a.clone();
        let out = var_dump_bytes(vm, &v);
        vm.echo_bytes(&out);
        if vm.exception.is_some() {
            break;
        }
    }
    Zval::Null
}''','''fn var_dump(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let outer = vm.ext.dump_objects.is_empty();
    for a in args.iter() {
        let v = a.clone();
        let out = var_dump_bytes(vm, &v);
        vm.echo_bytes(&out);
        if vm.exception.is_some() {
            break;
        }
    }
    if outer {
        // drop the live views the dumps created, after the handles are printed
        crate::builtins::simplexml::drop_dump_cache();
    }
    Zval::Null
}''')

# hold the views: `debug_props` for a SimpleXML object caches what it built
sub('''    if let Some(a) = super::classes::object_properties_hook(vm, o, true) {
        return a
            .iter()
            .map(|(k, v)| (k.clone(), v.clone(), None))
            .collect();
    }''','''    if let Some(a) = super::classes::object_properties_hook(vm, o, true) {
        // The reference stores these views in `sxe->properties`; the engine
        // prints `#handle`, so they have to stay alive until the dump is done.
        if super::simplexml::is_sxe(o) {
            super::simplexml::keep_for_dump(&a);
        }
        return a
            .iter()
            .map(|(k, v)| (k.clone(), v.clone(), None))
            .collect();
    }''')

open(p, 'w').write(s)
print("ok")
