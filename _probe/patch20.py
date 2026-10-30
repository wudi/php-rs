p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''    let (docp, errors) = if is_file {
        let (d, e) = dom::document::parse_file(vm, &DocProps::default(), src, options);
        (d, e)
    } else {
        let (d, e) = dom::document::parse(
            vm,
            &DocProps::default(),
            dom::document::LoadMode::String,
            src,
            options,
            false,
            false,
        );
        (d, e)
    };''','''    let (docp, errors) = if is_file {
        let (d, e) = dom::document::parse_file(vm, &DocProps::default(), src, options);
        (d, e)
    } else {
        let (d, e) = dom::document::parse_ex(
            vm,
            &DocProps::default(),
            dom::document::LoadMode::String,
            src,
            options,
            false,
            false,
            true,
        );
        (d, e)
    };''')

sub('''    if let Some(dr) = docref_of(o) {
        dr.bump();
    }
    let (prefix, localname) = split_qname(&qname);''','''    if let Some(dr) = docref_of(o) {
        dr.bump();
    }
    let (prefix, localname) = split_qname(&qname);''')

open(p, 'w').write(s)
print("ok")
