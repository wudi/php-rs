p = 'crates/php-engine/src/builtins/var.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''fn var_dump(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
}''','''fn var_dump(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    // SimpleXML keeps the views a dump materialises alive until it finishes
    // (see simplexml::dump_begin)
    crate::builtins::simplexml::dump_begin();
    for a in args.iter() {
        let v = a.clone();
        let out = var_dump_bytes(vm, &v);
        vm.echo_bytes(&out);
        if vm.exception.is_some() {
            break;
        }
    }
    crate::builtins::simplexml::dump_end();
    Zval::Null
}''')

sub('''    if let Some(a) = super::classes::object_properties_hook(vm, o, true) {
        // The reference stores these views in `sxe->properties`; the engine
        // prints `#handle`, so they have to stay alive until the dump is done.
        if super::simplexml::is_sxe(o) {
            super::simplexml::keep_for_dump(&a);
        }
        return a''','''    if let Some(a) = super::classes::object_properties_hook(vm, o, true) {
        return a''')

open(p, 'w').write(s)
print("ok")
