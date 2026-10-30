p = 'crates/php-engine/src/builtins/simplexml/methods.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


# `count()` reports the uninitialised object (GET_NODE), unlike __debugInfo.
sub('''fn count(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    Zval::Long(count_helper(vm, &o))
}''','''fn count(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    // `php_sxe_count_elements_helper` reaches `php_sxe_reset_iterator_*`,
    // whose `GET_NODE` reports the uninitialised object.
    if !has_node(&o) {
        get_node(vm, &o);
        return Zval::Null;
    }
    Zval::Long(count_helper(vm, &o))
}''')

# `__debugInfo` also goes through GET_NODE inside sxe_get_prop_hash.
sub('''fn debug_info(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_sxe(&o) {
        return Zval::Null;
    }
    Zval::arr(properties::prop_hash(vm, &o, true))
}''','''fn debug_info(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_sxe(&o) {
        return Zval::Null;
    }
    match properties::prop_hash(vm, &o, true) {
        Some(a) => Zval::arr(a),
        None => Zval::Null,
    }
}''')

# rewind()/next()/valid()/current()/key(): GET_NODE first, as
# php_sxe_rewind_iterator / php_sxe_move_forward_iterator do.
for name in ('rewind', 'next'):
    sub('''fn %s(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };''' % name, '''fn %s(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    if get_node(vm, &o).is_none() {
        return Zval::Null;
    }''' % name)

sub('''fn has_children(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };''','''fn has_children(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    // `hasChildren()` reads the iterator's current child, whose GET_NODE
    // reports an uninitialised view
    if !has_node(&o) {
        get_node(vm, &o);
        return Zval::Null;
    }''')

open(p, 'w').write(s)
print("ok")
