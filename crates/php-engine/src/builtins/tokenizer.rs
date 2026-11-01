//! ext/tokenizer: `token_get_all()`, `token_name()` and `PhpToken`
//! (ext/tokenizer/tokenizer.c). The token stream comes from `php_lexer`, whose
//! tokens already have the shape `token_get_all()` returns: every byte belongs
//! to exactly one token (whitespace and comments included), and each token
//! carries its start line and byte span.
//!
//! `TOKEN_PARSE` is the one mode the plain scanner cannot serve. Zend feeds the
//! source through the real parser and lets it retag tokens through
//! `zend_lex_tstring` (`ON_FEEDBACK`), which is why `X::class` yields a
//! `T_STRING` "class" while `class X` keeps `T_CLASS`.
//! `php_parser::feedback()` replays those retags onto the scanner's stream.
//!
//! Scanner errors (`Invalid numeric literal`, the removed `(real)` cast) are
//! raised only in `TOKEN_PARSE` mode; the plain path clears the exception, so
//! `token_get_all()` never throws.

use std::rc::Rc;

use php_lexer::{Token, TokenKind};

use super::{BuiltinClass, arg};
use crate::array::ZArray;
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::errors::{self, E};
use crate::zval::{ZStr, Zval};

/// `TOKEN_PARSE` (ext/tokenizer/php_tokenizer.h).
const TOKEN_PARSE: i64 = 1;

// ---- token ids -------------------------------------------------------------

/// `token_id` for a scanner kind: the `T_*` value `zend_language_parser.y`
/// gives it, or the byte itself for one-character tokens (`token_get_all()`
/// returns those as plain strings).
fn kind_id(kind: TokenKind) -> i64 {
    match kind {
        TokenKind::Char(c) => c as i64,
        other => super::tokenizer_ids::id(&other.name())
            .unwrap_or_else(|| panic!("no token id for {}", other.name())),
    }
}

/// `get_token_type_name()`: the canonical name of an id, `None` when the id
/// has none. Ids below 256 are single characters and have no table entry.
fn token_type_name(id: i64) -> Option<&'static str> {
    match id {
        0..=255 => None,
        _ => super::tokenizer_ids::name(id),
    }
}

fn short_tags(vm: &Vm) -> bool {
    vm.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
        !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
    })
}

// ---- TOKEN_PARSE -----------------------------------------------------------

/// The scanner errors Zend's `TOKEN_PARSE` path raises as `ParseError`s, plus
/// the casts it only warns about. Zend raises them while scanning, so they are
/// ordered by byte offset against the parser's own failure.
struct ScanIssues {
    /// fatal: `(real)` was removed and the string escapes are invalid
    fatal: Option<(usize, u32, String)>,
    /// `E_DEPRECATED` for a non-canonical cast
    deprecated: Vec<(usize, u32, String)>,
}

/// The non-canonical casts of `zend_language_scanner.l` (the canonical
/// spellings are `(int)`, `(float)`, `(string)`, `(bool)`).
fn cast_issue(src: &[u8], t: &Token) -> Option<(bool, String)> {
    if !matches!(
        t.kind,
        TokenKind::IntCast | TokenKind::DoubleCast | TokenKind::StringCast | TokenKind::BoolCast
    ) {
        return None;
    }
    let text = t.text(src);
    let mut word = text[1..text.len() - 1].to_ascii_lowercase();
    word.retain(|b| !matches!(b, b' ' | b'\t'));
    let (removed, canonical) = match word.as_slice() {
        b"integer" => (false, "int"),
        b"double" => (false, "float"),
        b"binary" => (false, "string"),
        b"boolean" => (false, "bool"),
        b"real" => (true, "float"),
        _ => return None,
    };
    let msg = if removed {
        "The (real) cast has been removed, use (float) instead".to_string()
    } else {
        format!(
            "Non-canonical cast ({}) is deprecated, use the ({canonical}) cast instead",
            String::from_utf8_lossy(&word)
        )
    };
    Some((removed, msg))
}

/// Zend's scanner order: a cast's warning is raised when the cast token is
/// scanned, and a string's escape errors when the literal is decoded (which
/// the lexer does while scanning it). `php_lexer` collects the latter
/// separately, so both lists are merged by offset.
fn scan_issues(src: &[u8], tokens: &[Token], lex_errors: &[php_lexer::LexError]) -> ScanIssues {
    let mut issues = ScanIssues {
        fatal: None,
        deprecated: Vec::new(),
    };
    for e in lex_errors {
        // (real) and the numeric/escape errors are all fatals
        let item = (e.offset, e.line, e.message.clone());
        if issues
            .fatal
            .as_ref()
            .is_none_or(|(off, _, _)| e.offset < *off)
        {
            issues.fatal = Some(item);
        }
    }
    for t in tokens {
        let Some((removed, msg)) = cast_issue(src, t) else {
            continue;
        };
        if removed {
            if issues
                .fatal
                .as_ref()
                .is_none_or(|(off, _, _)| t.start < *off)
            {
                issues.fatal = Some((t.start, t.line, msg));
            }
        } else {
            issues.deprecated.push((t.start, t.line, msg));
        }
    }
    issues.deprecated.sort_by_key(|(off, _, _)| *off);
    issues
}

/// `(real)` is reported by the scanner as a `ParseError` (a `T_ERROR` token),
/// so it must reach the error path `php_parser` uses for scanner errors.
fn throw_parse_error(vm: &mut Vm, msg: &str, line: u32) {
    let o = vm.new_exception(b"ParseError", msg.as_bytes(), 0);
    errors::set_ex_prop(&o, errors::EX_FILE, Zval::Str(ZStr::empty()));
    errors::set_ex_prop(&o, errors::EX_LINE, Zval::Long(line as i64));
    vm.throw(o);
}

// ---- the two tokenizers ----------------------------------------------------

/// `tokenize_common()` with `flags & TOKEN_PARSE == 0`: the plain scanner's
/// tokens. This path never throws (`zend_clear_exception()`).
fn tokenize_plain(vm: &Vm, src: &[u8]) -> Vec<Token> {
    php_lexer::tokenize_with(src, short_tags(vm))
}

/// `tokenize_common()` with `TOKEN_PARSE`: the parser runs, the scanner's
/// fatals win if they come first, then the deprecations are reported and the
/// parser's error is thrown. `None` means the caller gets no value (thrown).
fn tokenize_parse(vm: &mut Vm, src: &[u8]) -> Option<Vec<Token>> {
    let (tokens, lex_errors) = php_lexer::tokenize_and_errors(src, short_tags(vm));
    let issues = scan_issues(src, &tokens, &lex_errors);
    let parsed = php_parser::feedback(src, short_tags(vm));
    // the parser stops at the first token it cannot shift; a scanner fatal at
    // or before that token is the error Zend reports
    let parse_at = match &parsed {
        Err(e) => Some((e.offset, e.line, e.message.clone(), e.scanner)),
        Ok(_) => None,
    };
    let fatal_first = match (&issues.fatal, &parse_at) {
        (Some((off, _, _)), Some((pat, _, _, _))) => off <= pat,
        (Some(_), None) => true,
        _ => false,
    };
    if let Some((_, line, msg)) = issues.fatal.as_ref().filter(|_| fatal_first) {
        throw_parse_error(vm, msg, *line);
        return None;
    }
    // the parser succeeded: only the deprecations can still fail (through an
    // error handler that throws)
    let stop = match &parse_at {
        Some((off, _, _, true)) => *off,
        _ => usize::MAX,
    };
    for (off, line, msg) in &issues.deprecated {
        if *off > stop {
            break;
        }
        vm.error_at(E::DEPRECATED, msg, ZStr::empty(), *line);
        if vm.exception.is_some() || vm.bailout {
            return None;
        }
    }
    let retagged = match parsed {
        Ok(f) => f,
        Err(e) => {
            throw_parse_error(vm, &e.message, e.line);
            return None;
        }
    };
    Some(apply_feedback(tokens, &retagged))
}

/// `ON_FEEDBACK`: the retagged token becomes `T_STRING`, keeping its text.
fn apply_feedback(mut tokens: Vec<Token>, retags: &[php_parser::Feedback]) -> Vec<Token> {
    for f in retags {
        if let Some(t) = tokens.iter_mut().find(|t| t.start == f.start) {
            t.kind = TokenKind::String;
        }
    }
    tokens
}

// ---- results ---------------------------------------------------------------

/// Add one token as `token_get_all()`/`PhpToken::tokenize()` returns it.
fn add_token(vm: &mut Vm, out: &mut ZArray, src: &[u8], t: &Token, class: Option<&Rc<ClassEntry>>) {
    let id = kind_id(t.kind);
    let text = || ZStr::from_slice(t.text(src));
    let Some(ce) = class else {
        match id {
            0..=255 => out.push(Zval::Str(text())),
            _ => out.push(Zval::arr(
                [Zval::Long(id), Zval::Str(text()), Zval::Long(t.line as i64)]
                    .into_iter()
                    .collect(),
            )),
        };
        return;
    };
    // `zend_objects_new(token_class)`: every default property (a subclass may
    // add more) is initialized, then the four token slots are filled with
    // `ZVAL_LONG`/`ZVAL_STR` (no type check and no readonly guard, exactly
    // like `add_token()`)
    let o = vm.instantiate_raw(ce);
    write_slot(&o, 0, Zval::Long(id));
    write_slot(&o, 1, Zval::Str(text()));
    write_slot(&o, 2, Zval::Long(t.line as i64));
    write_slot(&o, 3, Zval::Long(t.start as i64));
    out.push(Zval::Obj(o));
}

/// The array `token_get_all()`/`PhpToken::tokenize()` returns, or `None` when
/// the mode already threw.
fn token_array(
    vm: &mut Vm,
    src: &[u8],
    flags: i64,
    class: Option<&Rc<ClassEntry>>,
) -> Option<ZArray> {
    let tokens = if flags & TOKEN_PARSE != 0 {
        tokenize_parse(vm, src)?
    } else {
        tokenize_plain(vm, src)
    };
    let mut out = ZArray::new();
    for t in &tokens {
        add_token(vm, &mut out, src, t, class);
    }
    Some(out)
}

// ---- PhpToken --------------------------------------------------------------

/// `php_token_get_id`/`php_token_get_text`: the declared slot's value, or the
/// uninitialized typed-property error.
fn token_slot(vm: &mut Vm, o: &ZObj, slot: usize, name: &str, class: &str) -> Option<Zval> {
    let v = o.props.borrow().get(slot).cloned().unwrap_or(Zval::Undef);
    if !v.is_undef() {
        return Some(v.deref());
    }
    vm.plain_error(format!(
        "Typed property {class}::${name} must not be accessed before initialization"
    ));
    None
}

fn this_token(vm: &mut Vm) -> Option<ZObj> {
    vm.this()
}

fn token_id(vm: &mut Vm) -> Option<i64> {
    let o = this_token(vm)?;
    let class = o.class_name().c_str();
    let v = token_slot(vm, &o, 0, "id", &class)?;
    match v {
        Zval::Long(l) => Some(l),
        // `ZEND_ASSERT(Z_TYPE_P(id) == IS_LONG)` in the reference
        _ => Some(0),
    }
}

fn token_text(vm: &mut Vm) -> Option<ZStr> {
    let o = this_token(vm)?;
    let class = o.class_name().c_str();
    let v = token_slot(vm, &o, 1, "text", &class)?;
    match v {
        Zval::Str(s) => Some(s),
        _ => Some(ZStr::empty()),
    }
}

fn tokenize_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let src = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = match arg(args, 1) {
        Zval::Long(l) => l,
        _ => 0,
    };
    // `zend_get_called_scope(execute_data)`: `MyPhpToken::tokenize()` builds
    // MyPhpToken objects
    let class = vm
        .frames
        .last()
        .and_then(|f| f.called_scope.clone())
        .or_else(|| vm.find_class(b"phptoken"));
    // abstract classes are rejected up front, before the first token exists
    if let Some(ce) = &class {
        if ce.is_abstract() {
            vm.plain_error(format!(
                "Cannot instantiate abstract class {}",
                ce.name.c_str()
            ));
            return Zval::Null;
        }
        if !vm.ensure_class_constants(ce) {
            return Zval::Null;
        }
    }
    match token_array(vm, &src, flags, class.as_ref()) {
        Some(a) => Zval::arr(a),
        None => Zval::Null,
    }
}

fn construct_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_token(vm) else {
        return Zval::Null;
    };
    let num = |i: usize| match arg(args, i) {
        Zval::Long(l) => l,
        _ => -1,
    };
    // `ZVAL_LONG(OBJ_PROP_NUM(obj, 2), line)`: the slots are written directly,
    // so `new PhpToken(1, 'a', -1)` keeps -1 (a property assignment would
    // raise "must be greater than or equal to -1" instead)
    let id = num(0);
    let line = num(2);
    let pos = num(3);
    let text = ZStr::from_slice(&vm.zval_to_bytes_silent(&arg(args, 1)));
    write_slot(&o, 0, Zval::Long(id));
    write_slot(&o, 1, Zval::Str(text));
    write_slot(&o, 2, Zval::Long(line));
    write_slot(&o, 3, Zval::Long(pos));
    Zval::Null
}

/// `ZVAL_*` straight into a declared property slot, bypassing the type check
/// and the readonly guard, as tokenizer.c's `__construct` and `add_token` do.
fn write_slot(o: &ZObj, i: usize, v: Zval) {
    let mut props = o.props.borrow_mut();
    if i < props.len() {
        props[i] = v;
    }
    drop(props);
    let mut flags = o.slot_flags.borrow_mut();
    if i < flags.len() {
        flags[i] = 0;
    }
}

/// `ZEND_ASSERT(Z_TYPE_P(id) == IS_LONG)`: `php_token_get_id` returns the
/// declared slot, which ZPP keeps an int.
fn is_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let kind = arg(args, 0);
    match &kind {
        Zval::Long(k) => match token_id(vm) {
            Some(id) => Zval::Bool(id == *k),
            None => Zval::Null,
        },
        Zval::Str(s) => {
            let s = s.clone();
            match token_text(vm) {
                Some(text) => Zval::Bool(text.as_bytes() == s.as_bytes()),
                None => Zval::Null,
            }
        }
        Zval::Arr(a) => {
            let mut id: Option<Option<i64>> = None;
            let mut text: Option<Option<ZStr>> = None;
            for (_, v) in a.iter() {
                match v.deref() {
                    Zval::Long(k) => {
                        let cur = *id.get_or_insert_with(|| token_id(vm));
                        match cur {
                            Some(cur) if cur == k => return Zval::Bool(true),
                            Some(_) => {}
                            None => return Zval::Null,
                        }
                    }
                    Zval::Str(s) => {
                        let cur = text.get_or_insert_with(|| token_text(vm)).clone();
                        match cur {
                            Some(cur) if cur.as_bytes() == s.as_bytes() => {
                                return Zval::Bool(true);
                            }
                            Some(_) => {}
                            None => return Zval::Null,
                        }
                    }
                    other => {
                        vm.arg_error(
                            "TypeError",
                            1,
                            &format!(
                                "must only have elements of type string|int, {} given",
                                type_name(&other)
                            ),
                        );
                        return Zval::Null;
                    }
                }
            }
            Zval::Bool(false)
        }
        other => {
            vm.arg_error(
                "TypeError",
                1,
                &format!(
                    "must be of type string|int|array, {} given",
                    type_name(other)
                ),
            );
            Zval::Null
        }
    }
}

fn is_ignorable_method(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(id) = token_id(vm) else {
        return Zval::Null;
    };
    // `PhpToken::isIgnorable()` (tokenizer.c:200): whitespace, comments, doc
    // comments and the open tag (the close tag and inline HTML are not)
    let ignorable = [
        TokenKind::Whitespace,
        TokenKind::Comment,
        TokenKind::DocComment,
        TokenKind::OpenTag,
    ]
    .iter()
    .any(|k| kind_id(*k) == id);
    Zval::Bool(ignorable)
}

fn get_token_name_method(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(id) = token_id(vm) else {
        return Zval::Null;
    };
    if id < 256 {
        // `RETURN_CHAR`: exactly one byte, so a negative id yields a raw 0xFF
        // (not a UTF-8 replacement character)
        return Zval::Str(ZStr::from_slice(&[id as u8]));
    }
    match token_type_name(id) {
        Some(n) => Zval::from(n),
        None => Zval::Null,
    }
}

fn to_string_method(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    match token_text(vm) {
        Some(t) => Zval::Str(t),
        None => Zval::Null,
    }
}

/// `zend_zval_value_name()`: what `Z_PARAM_ZVAL` errors call the value. An
/// object is named by its class (`stdClass`), as in every ZPP message.
fn type_name(v: &Zval) -> String {
    match v {
        Zval::Ref(r) => {
            let inner = r.borrow();
            match &*inner {
                Zval::Obj(o) => o.class_name().c_str(),
                other => type_name(other),
            }
        }
        Zval::Obj(o) => o.class_name().c_str(),
        Zval::Null | Zval::Undef => "null".into(),
        Zval::Bool(_) => "bool".into(),
        Zval::Long(_) => "int".into(),
        Zval::Double(_) => "float".into(),
        Zval::Str(_) => "string".into(),
        Zval::Arr(_) => "array".into(),
        Zval::Resource(_) => "resource".into(),
    }
}

// ---- functions -------------------------------------------------------------

/// `token_get_all()` (tokenizer.c:551).
fn token_get_all(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let src = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = match arg(args, 1) {
        Zval::Long(l) => l,
        _ => 0,
    };
    match token_array(vm, &src, flags, None) {
        Some(a) => Zval::arr(a),
        None => Zval::Null,
    }
}

/// `token_name()` (tokenizer.c:569): `UNKNOWN` for an id without a name.
fn token_name(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let id = match arg(args, 0) {
        Zval::Long(l) => l,
        _ => 0,
    };
    let _ = vm;
    Zval::from(token_type_name(id).unwrap_or("UNKNOWN"))
}

pub static FUNCS: &[(&str, BuiltinFn)] =
    &[("token_get_all", token_get_all), ("token_name", token_name)];

pub static PHP_TOKEN: BuiltinClass = BuiltinClass::new(
    "phptoken",
    &[
        ("tokenize", tokenize_method),
        ("__construct", construct_method),
        ("is", is_method),
        ("isignorable", is_ignorable_method),
        ("gettokenname", get_token_name_method),
        ("__tostring", to_string_method),
    ],
);
