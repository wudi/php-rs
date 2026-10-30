p = 'crates/php-engine/src/builtins/simplexml/methods.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''    let (docp, errors) = if is_url {
        dom::document::parse_file(vm, &dom::DocProps::default(), &data, options)
    } else {
        // `xmlReadMemory` directly: no DOMDocument parser options
        let mut errs = dom::document::ParseErrors::default();
        let p = super::read_memory(&data, options);
        if p.is_null() {
            errs.entries.push((false, Vec::new()));
        }
        (Some(p).filter(|p| !p.is_null()), errs)
    };''','''    let (docp, errors) = if is_url {
        dom::document::parse_file(vm, &dom::DocProps::default(), &data, options)
    } else {
        // `xmlReadMemory` directly: no DOMDocument parser options, and a NULL
        // error context, so the messages come from the global handler
        dom::document::parse_ex(
            vm,
            &dom::DocProps::default(),
            dom::document::LoadMode::String,
            &data,
            options,
            false,
            false,
            true,
        )
    };''')

open(p, 'w').write(s)
print("ok")
