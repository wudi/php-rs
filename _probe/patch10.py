p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''pub fn is_sxe(o: &ZObj) -> bool {''','''thread_local! {
    /// Views `var_dump()` materialised, held until the outermost dump returns.
    /// Zend keeps these alive in `sxe->properties`, and the engine prints the
    /// object handle (`#3`), so the views must not be freed while the dump
    /// runs or the next object would reuse their handle.
    static DUMP_VIEWS: RefCell<Vec<Zval>> = const { RefCell::new(Vec::new()) };
}

/// Hold every object in a property table built for `var_dump`.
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
}

pub fn is_sxe(o: &ZObj) -> bool {''')

open(p, 'w').write(s)
print("ok")
