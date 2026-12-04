//! Zend/zend_highlight.c: `highlight_string()` / `highlight_file()`.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn ini(vm: &Vm, name: &str) -> Vec<u8> {
    if let Some(v) = vm.ini.get(name.as_bytes()) {
        return v.to_vec();
    }
    super::errfuncs::ini_default(name.as_bytes())
        .unwrap_or_default()
        .as_bytes()
        .to_vec()
}

/// `zend_html_putc`: `<`, `>` and `&` are escaped, a tab becomes four spaces.
fn html_puts(out: &mut Vec<u8>, st: &[u8]) {
    for &c in st {
        match c {
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            b'&' => out.extend_from_slice(b"&amp;"),
            b'\t' => out.extend_from_slice(b"    "),
            _ => out.push(c),
        }
    }
}

/// `zend_highlight`: colours follow the token kind, and a `<span>` is opened
/// only when the colour changes.
pub fn highlight(vm: &Vm, src: &[u8]) -> Vec<u8> {
    let html = ini(vm, "highlight.html");
    let comment = ini(vm, "highlight.comment");
    let kw = ini(vm, "highlight.keyword");
    let dflt = ini(vm, "highlight.default");
    let string = ini(vm, "highlight.string");

    let mut out = Vec::new();
    out.extend_from_slice(b"<pre><code style=\"color: ");
    out.extend_from_slice(&html);
    out.extend_from_slice(b"\">");
    let mut last = html.clone();
    for t in php_lexer::tokenize(src) {
        use php_lexer::TokenKind as K;
        let next = match t.kind {
            K::InlineHtml => html.clone(),
            K::Comment | K::DocComment => comment.clone(),
            K::OpenTag
            | K::OpenTagWithEcho
            | K::CloseTag
            | K::Line
            | K::File
            | K::Dir
            | K::TraitC
            | K::MethodC
            | K::FuncC
            | K::PropertyC
            | K::NsC
            | K::ClassC => dflt.clone(),
            K::Char(b'"') | K::EncapsedAndWhitespace | K::ConstantEncapsedString => string.clone(),
            K::Whitespace => {
                html_puts(&mut out, t.text(src));
                continue;
            }
            // in non-parser mode only the value-carrying tokens below get a
            // zval, so Zend's `default:` arm gives everything else the keyword
            // colour
            K::String
            | K::StringVarname
            | K::LNumber
            | K::DNumber
            | K::NumString
            | K::Variable
            | K::NameRelative
            | K::NameQualified
            | K::NameFullyQualified => dflt.clone(),
            _ => kw.clone(),
        };
        if last != next {
            if last != html {
                out.extend_from_slice(b"</span>");
            }
            if next != html {
                out.extend_from_slice(b"<span style=\"color: ");
                out.extend_from_slice(&next);
                out.extend_from_slice(b"\">");
            }
            last = next;
        }
        html_puts(&mut out, t.text(src));
    }
    if last != html {
        out.extend_from_slice(b"</span>");
    }
    out.extend_from_slice(b"</code></pre>");
    out
}

/// `zend_strip`: whitespace runs collapse to one space, comments vanish, and
/// an open/close tag keeps its trailing newline.
pub fn strip(src: &[u8]) -> Vec<u8> {
    use php_lexer::TokenKind as K;
    let toks = php_lexer::tokenize(src);
    let mut out = Vec::new();
    let mut prev_space = false;
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        i += 1;
        match t.kind {
            K::Whitespace => {
                if !prev_space {
                    out.push(b' ');
                }
                prev_space = true;
                continue;
            }
            // a comment leaves prev_space alone: the whitespace on either
            // side of it still collapses to one space (zend_highlight.c:180)
            K::Comment | K::DocComment => continue,
            K::EndHeredoc => {
                out.extend_from_slice(t.text(src));
                // the token after the closing marker is a newline or ';'
                if i < toks.len() && toks[i].kind != K::Whitespace {
                    out.extend_from_slice(toks[i].text(src));
                    i += 1;
                }
                out.push(b'\n');
                prev_space = true;
                continue;
            }
            _ => out.extend_from_slice(t.text(src)),
        }
        prev_space = false;
    }
    out
}

fn php_strip_whitespace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    // `php_output_start_default` → `php_output_handler_start` (main/output.c:541):
    // a deactivated output system returns FAILURE, and a start from inside a
    // running handler is the lock fatal. Deactivated is checked first.
    if !vm.output_activated {
        vm.throw_error("Error", "Unable to start output handler");
        return Zval::Null;
    }
    if vm.ob_lock_error("php_strip_whitespace") {
        return Zval::Null;
    }
    match super::streams::open_for_scanning(vm, &path, "php_strip_whitespace") {
        Some(src) => Zval::Str(ZStr::new(strip(&src))),
        None => Zval::Str(ZStr::empty()),
    }
}

fn highlight_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let want = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    if want && !vm.output_activated {
        vm.throw_error("Error", "Unable to start output handler");
        return Zval::Null;
    }
    if want && vm.ob_lock_error("highlight_string") {
        return Zval::Null;
    }
    let st = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let o = highlight(vm, &st);
    if want {
        return Zval::Str(ZStr::new(o));
    }
    vm.echo_bytes(&o);
    Zval::Bool(true)
}

fn highlight_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let want = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    if want && !vm.output_activated {
        vm.throw_error("Error", "Unable to start output handler");
        return Zval::Null;
    }
    if want && vm.ob_lock_error("highlight_file") {
        return Zval::Null;
    }
    let src = match super::streams::open_for_scanning(vm, &path, "highlight_file") {
        Some(s) => s,
        None => {
            // ZMSG_FAILED_HIGHLIGHT_FOPEN; the stream warning came first
            vm.warn(format!(
                "highlight_file(): Failed opening '{}' for highlighting",
                String::from_utf8_lossy(&path)
            ));
            return Zval::Bool(false);
        }
    };
    let o = highlight(vm, &src);
    if has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1)) {
        return Zval::Str(ZStr::new(o));
    }
    vm.echo_bytes(&o);
    Zval::Bool(true)
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("standard", highlight_string(
        php_param!(string: string), php_param!("return": bool = php_default!(false))
    ) -> (string|true)),
    php_function!("standard", highlight_file(
        php_param!(filename: string), php_param!("return": bool = php_default!(false))
    ) -> (string|bool)),
    php_function!("standard", php_strip_whitespace(php_param!(filename: string)) -> string),
    php_function!("standard", "show_source" => highlight_file(
        php_param!(filename: string), php_param!("return": bool = php_default!(false))
    ) -> (string|bool)),
];
