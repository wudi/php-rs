p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()
old = '''pub fn docref_of(o: &ZObj) -> Option<Rc<DocRef>> {'''
new = '''/// `GET_NODE` without the error message: does the view hold a node?
pub fn has_node(o: &ZObj) -> bool {
    with(o, |d| !d.node.get().is_null()).unwrap_or(false)
}

pub fn docref_of(o: &ZObj) -> Option<Rc<DocRef>> {'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)

p = 'crates/php-engine/src/builtins/simplexml/properties.rs'
s = open(p).read()
old = '''/// `sxe_prop_is_empty`: the `_IS_BOOL` cast and `empty()`.
pub fn prop_is_empty(o: &ZObj) -> bool {
    let mut node = match with(o, |d| d.node.get()) {
        Some(n) if !n.is_null() => n,
        _ => return true,
    };'''
new = '''/// `sxe_prop_is_empty`: the `_IS_BOOL` cast and `empty()`.
pub fn prop_is_empty(o: &ZObj) -> bool {
    let mut node = match with(o, |d| d.node.get()) {
        Some(n) if !n.is_null() => n,
        _ => return true,
    };'''
assert old in s
old2 = '''/// `sxe_get_prop_hash`.
pub fn prop_hash(vm: &mut Vm, o: &ZObj, is_debug: bool) -> crate::array::ZArray {
    let mut rv = crate::array::ZArray::new();
    let Some(mut node) = with(o, |d| d.node.get()) else {
        return rv;
    };'''
new2 = '''/// `sxe_get_prop_hash`. `None` is the reference's `GET_NODE` failure: every
/// caller except `__debugInfo` and the internal debug view reads the node
/// before calling, so only those two report "not properly initialized".
pub fn prop_hash(vm: &mut Vm, o: &ZObj, is_debug: bool) -> Option<crate::array::ZArray> {
    let mut rv = crate::array::ZArray::new();
    let Some(mut node) = with(o, |d| d.node.get()) else {
        return Some(rv);
    };'''
assert old2 in s
s = s.replace(old2, new2, 1)
# early returns inside prop_hash become Some(rv)
s = s.replace('''    if node.is_null() {
        return rv;
    }
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    let filter = iter_name(o);
    let doc = dom::doc_of(o);''','''    if node.is_null() {
        return Some(rv);
    }
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    let filter = iter_name(o);
    let doc = dom::doc_of(o);''',1)
s = s.replace('''    let mut node = first_node(vm, o, with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut()));
    if node.is_null() || it == IterType::AttrList {
        return rv;
    }
    let mut use_iter = false;
    if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
        let c = dom::node_children(node);
        let s = node_list_string(doc, c);
        rv.push(Zval::Str(ZStr::from_slice(&s)));
        return rv;
    }''','''    let mut node = first_node(vm, o, with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut()));
    if node.is_null() || it == IterType::AttrList {
        return Some(rv);
    }
    let mut use_iter = false;
    if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
        let c = dom::node_children(node);
        let s = node_list_string(doc, c);
        rv.push(Zval::Str(ZStr::from_slice(&s)));
        return Some(rv);
    }''',1)
s = s.replace('''        node = next_in_hash(o, node, use_iter);
    }
    rv
}''','''        node = next_in_hash(o, node, use_iter);
    }
    Some(rv)
}''',1)
s = s.replace('''pub fn debug_props(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    Some(prop_hash(vm, o, true))
}

pub fn properties_for(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    Some(prop_hash(vm, o, false))
}''','''pub fn debug_props(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    prop_hash(vm, o, true)
}

/// `sxe_get_properties`: reached only after the node was read (`GET_NODE`
/// already reported), so a null node yields an empty table.
pub fn properties_for(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    Some(prop_hash(vm, o, false).unwrap_or_default())
}''',1)
open(p, 'w').write(s)
print("ok")
