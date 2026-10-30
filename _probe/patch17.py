p = 'crates/php-engine/src/builtins/simplexml/mod.rs'
s = open(p).read()


def sub(old, new):
    global s
    assert old in s, old[:80]
    s = s.replace(old, new, 1)


sub('''/// The parse warnings `php_libxml_ctx_error` reports for a failed parse. The
/// reference's message is `<func>(): <libxml text>`, which the shim's
/// accumulator already formats as a complete message.
pub fn emit_parse_errors(vm: &mut Vm, func: &str, errors: &dom::document::ParseErrors) {
    dom::document::emit_parse_errors(vm, func, errors);
}''','''/// The parse warnings a failed parse reports. SimpleXML parses outside a
/// `DOMDocument` context, so libxml2's callback is the global one and the
/// reference's `php_libxml_internal_error_handler_ex` falls to its `default`
/// arm: `php_error_docref(NULL, E_WARNING, "%s", msg)`, i.e. the message with
/// no `in Entity, line: N` suffix (see `ext/simplexml/tests/gh14638.phpt`).
pub fn emit_parse_errors(vm: &mut Vm, func: &str, errors: &dom::document::ParseErrors) {
    use crate::vm::errors::E;
    for (is_warning, msg) in &errors.entries {
        if msg.is_empty() {
            continue;
        }
        let level = if *is_warning { E::NOTICE } else { E::WARNING };
        let mut m = func.as_bytes().to_vec();
        m.extend_from_slice(b"(): ");
        m.extend_from_slice(msg);
        let (file, line) = vm.current_location();
        vm.error_at_bytes(level, &m, file, line);
    }
}''')

# `xmlReadMemory` with RECOVER returns a document even when not well formed:
# the reference keeps the whole tree, so the root element exists.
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
    };''')

open(p, 'w').write(s)
print("ok")
