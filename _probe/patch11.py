p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''/// Hold every object in a property table built for `var_dump`.
pub fn keep_for_dump(a: &crate::array::ZArray) {
    DUMP_VIEWS.with(|v| {
        let mut v = v.borrow_mut();
        for (_, z) in a.iter() {
            keep_zval(&mut v, z);
        }
    });
}

fn keep_zval(out: &mut Vec<Zval>, z: &Zval) {
    match z {
        Zval::Obj(_) => out.push(z.clone()),
        Zval::Arr(a) => {
            for (_, x) in a.iter() {
                keep_zval(out, x);
            }
        }
        _ => {}
    }
}

/// Release the views a `var_dump()` created.
pub fn drop_dump_cache() {
    DUMP_VIEWS.with(|v| v.borrow_mut().clear());
}''','''thread_local! {
    /// Non-zero while a `var_dump()` is running.
    static DUMP_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Every view built while a `var_dump()` runs is held: Zend stores them in
/// `sxe->properties` and the dump prints object handles, so a view that died
/// early would let the next one reuse its `#n`.
pub fn dump_begin() {
    DUMP_DEPTH.with(|d| d.set(d.get() + 1));
}

pub fn dump_end() {
    DUMP_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    if DUMP_DEPTH.with(|d| d.get()) == 0 {
        DUMP_VIEWS.with(|v| v.borrow_mut().clear());
    }
}

fn keep_if_dumping(o: &ZObj) {
    if DUMP_DEPTH.with(|d| d.get()) > 0 {
        DUMP_VIEWS.with(|v| v.borrow_mut().push(Zval::Obj(o.clone())));
    }
}''')

# every view creation is a candidate
sub('''    with(&o, |d| {
        d.node.set(node);
        *d.doc.borrow_mut() = doc;
        d.iter_type.set(itertype);
        d.iter_name.replace(name.map(|n| n.to_vec()));''','''    keep_if_dumping(&o);
    with(&o, |d| {
        d.node.set(node);
        *d.doc.borrow_mut() = doc;
        d.iter_type.set(itertype);
        d.iter_name.replace(name.map(|n| n.to_vec()));''')

open(p, 'w').write(s)
print("ok")
