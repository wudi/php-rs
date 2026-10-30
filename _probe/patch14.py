p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()
old = '''pub fn dump_end() {
    DUMP_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    if DUMP_DEPTH.with(|d| d.get()) == 0 {
        DUMP_VIEWS.with(|v| v.borrow_mut().clear());
    }
}'''
new = '''pub fn dump_end() {
    DUMP_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    if DUMP_DEPTH.with(|d| d.get()) == 0 {
        // Drop in creation order so `zend_objects_store_put`'s LIFO free list
        // ends up handing the oldest handle back first, as the reference's
        // second `var_dump()` of the same tree shows.
        DUMP_VIEWS.with(|v| {
            let mut views = std::mem::take(&mut *v.borrow_mut());
            views.reverse();
            drop(views);
        });
    }
}'''
assert old in s
s = s.replace(old, new, 1)
open(p, 'w').write(s)
print("ok")
