//! ext/standard/url_scanner_ex.re: the URL rewriter behind
//! `output_add_rewrite_var()` and transparent session ids.

use std::collections::HashSet;

use super::errfuncs::ini_default;
use super::string::url_encode;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// One of the two rewriters: `url_adapt_output_ex` (is_session = false) or
/// `url_adapt_session_ex`.
#[derive(Default, Clone)]
pub struct Scanner {
    /// which context this is (`ctx->type`)
    is_session: bool,
    /// smart_str url_app / form_app: what a URL / a form gets appended
    pub url_app: Vec<u8>,
    pub form_app: Vec<u8>,
    /// not yet scanned input (`ctx->buf`)
    buf: Vec<u8>,
    /// `ctx->state`: 0 plain, 1 tag, 2 next arg, 3 arg, 4 before val, 5 val
    state: u8,
    /// the tag being scanned, lowercased
    tag: Vec<u8>,
    /// its rewrite attribute, `None` when the tag is not rewritten
    lookup: Option<Vec<u8>>,
    /// the attribute being scanned
    arg: Vec<u8>,
    /// `ctx->tag_type`: TAG_FORM when the tag is `<form>`
    tag_type: u8,
    /// `ctx->attr_type`: ATTR_ACTION for a form's action
    attr_type: u8,
    attr_val: Vec<u8>,
    /// `ctx->active`: the rewriter has been started
    pub active: bool,
}

const TAG_FORM: u8 = 1;
const ATTR_ACTION: u8 = 1;

/// `php_ini_on_update_tags`: `a=href,form=` -> [(a, href), (form, "")].
fn tag_table(list: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    for key in list.split(|&c| c == b',') {
        if let Some(eq) = key.iter().position(|&c| c == b'=') {
            out.push((key[..eq].to_ascii_lowercase(), key[eq + 1..].to_vec()));
        }
    }
    out
}

/// `php_ini_on_update_hosts`: a comma-separated host list, lowercased.
fn host_table(list: &[u8]) -> HashSet<Vec<u8>> {
    list.split(|&c| c == b',')
        .filter(|k| !k.is_empty())
        .map(|k| k.to_ascii_lowercase())
        .collect()
}

/// A directive's value: the live one, else its default.
fn ini_val(vm: &Vm, name: &[u8]) -> Vec<u8> {
    match vm.ini.get(name) {
        Some(v) => v.as_bytes().to_vec(),
        None => ini_default(name).unwrap_or_default().as_bytes().to_vec(),
    }
}

fn arg_separator(vm: &Vm) -> Vec<u8> {
    let s = ini_val(vm, b"arg_separator.output");
    if s.is_empty() { b"&".to_vec() } else { s }
}

/// The scanner for the session context, or the output one.
pub fn scanner<'a>(vm: &'a mut Vm<'_>, is_session: bool) -> &'a mut Scanner {
    if is_session {
        &mut vm.ext.session_scanner
    } else {
        &mut vm.ext.output_scanner
    }
}

/// `$_SERVER['HTTP_HOST']` without its port (`check_http_host`).
fn http_host(vm: &mut Vm) -> Option<Vec<u8>> {
    vm.var_update(0, b"_SERVER", |slot| {
        let Zval::Arr(a) = slot else { return None };
        a.query_str(b"HTTP_HOST", |value| {
            let Zval::Str(h) = value else { return None };
            let h = h.as_bytes();
            Some(match h.iter().position(|&c| c == b':') {
                Some(p) => h[..p].to_vec(),
                None => h.to_vec(),
            })
        })
        .flatten()
    })
}

impl Scanner {
    fn tags(&self, vm: &Vm) -> Vec<(Vec<u8>, Vec<u8>)> {
        let name: &[u8] = if self.is_session {
            b"session.trans_sid_tags"
        } else {
            b"url_rewriter.tags"
        };
        tag_table(&ini_val(vm, name))
    }

    fn hosts(&self, vm: &Vm) -> HashSet<Vec<u8>> {
        let name: &[u8] = if self.is_session {
            b"session.trans_sid_hosts"
        } else {
            b"url_rewriter.hosts"
        };
        host_table(&ini_val(vm, name))
    }

    /// `append_modified_url`: copy `url` into `out`, appending `url_app`.
    fn append_modified_url(&self, url: &[u8], sep: &[u8], out: &mut Vec<u8>, vm: &Vm) {
        let Some(p) = super::string::url_parse(url) else {
            out.extend_from_slice(url);
            return;
        };
        // "#mark" keeps its meaning, and only http/https is rewritten
        if p.fragment.is_some() && url.first() == Some(&b'#') {
            out.extend_from_slice(url);
            return;
        }
        if let Some(s) = &p.scheme
            && !s.eq_ignore_ascii_case(b"http")
            && !s.eq_ignore_ascii_case(b"https")
        {
            out.extend_from_slice(url);
            return;
        }
        if let Some(h) = &p.host
            && !self.hosts(vm).contains(&h.to_ascii_lowercase())
        {
            out.extend_from_slice(url);
            return;
        }
        // "http://php.net" has nowhere to put the query: add "/?"
        if p.path.is_none() && p.query.is_none() && p.fragment.is_none() {
            out.extend_from_slice(url);
            out.extend_from_slice(b"/?");
            out.extend_from_slice(&self.url_app);
            return;
        }
        if let Some(s) = &p.scheme {
            out.extend_from_slice(s);
            out.extend_from_slice(b"://");
        } else if url.starts_with(b"//") {
            out.extend_from_slice(b"//");
        }
        if let Some(u) = &p.user {
            out.extend_from_slice(u);
            if let Some(pw) = &p.pass {
                out.extend_from_slice(pw);
                out.push(b':');
            }
            out.push(b'@');
        }
        if let Some(h) = &p.host {
            out.extend_from_slice(h);
        }
        if let Some(port) = p.port {
            out.push(b':');
            out.extend_from_slice(port.to_string().as_bytes());
        }
        if let Some(path) = &p.path {
            out.extend_from_slice(path);
        }
        out.push(b'?');
        match &p.query {
            Some(q) => {
                out.extend_from_slice(q);
                out.extend_from_slice(sep);
                out.extend_from_slice(&self.url_app);
            }
            None => out.extend_from_slice(&self.url_app),
        }
        if let Some(f) = &p.fragment {
            out.push(b'#');
            out.extend_from_slice(f);
        }
    }

    /// `check_host_whitelist`: may the hidden inputs follow this form?
    fn form_allowed(&self, vm: &mut Vm) -> bool {
        if self.attr_val.is_empty() {
            return true;
        }
        let Some(p) = super::string::url_parse(&self.attr_val) else {
            return false;
        };
        if let Some(s) = &p.scheme
            && !s.eq_ignore_ascii_case(b"http")
            && !s.eq_ignore_ascii_case(b"https")
        {
            return false;
        }
        let Some(h) = &p.host else {
            return true;
        };
        let allowed = self.hosts(vm);
        if allowed.is_empty() {
            return http_host(vm).is_some_and(|x| x.eq_ignore_ascii_case(h));
        }
        allowed.contains(&h.to_ascii_lowercase())
    }

    /// `handle_form`: the hidden inputs follow `<form ...>`.
    fn handle_form(&self, out: &mut Vec<u8>, vm: &mut Vm) {
        if self.tag == b"form" && !self.form_app.is_empty() && self.form_allowed(vm) {
            out.extend_from_slice(&self.form_app);
        }
    }

    /// `xx_mainloop`: rewrite `data` into a new buffer. `flush` finishes the
    /// pending tail, as a FINAL/FLUSH op does.
    pub fn scan(&mut self, data: &[u8], flush: bool, vm: &mut Vm) -> Vec<u8> {
        let sep = arg_separator(vm);
        let mut b = std::mem::take(&mut self.buf);
        b.extend_from_slice(data);
        let n = b.len();
        let mut out = Vec::with_capacity(n);
        let mut i = 0;
        // on `stop` the bytes the current state has not consumed stay buffered
        while i < n {
            match self.state {
                0 => {
                    // STATE_PLAIN: "<" starts a tag, everything else passes
                    match b[i..].iter().position(|&c| c == b'<') {
                        Some(p) => {
                            out.extend_from_slice(&b[i..i + p]);
                            out.push(b'<');
                            i += p + 1;
                            self.state = 1;
                        }
                        None => {
                            out.extend_from_slice(&b[i..]);
                            i = n;
                        }
                    }
                }
                1 => {
                    // STATE_TAG: a tag name; a stray "<" goes back to plain
                    let e = b[i..]
                        .iter()
                        .position(|&c| !(c.is_ascii_alphabetic() || c == b':'))
                        .map_or(n, |p| i + p);
                    if e == i {
                        out.push(b[i]);
                        i += 1;
                        self.state = 0;
                        continue;
                    }
                    self.tag = b[i..e].to_ascii_lowercase();
                    self.lookup = self
                        .tags(vm)
                        .iter()
                        .find(|(t, _)| *t == self.tag)
                        .map(|(_, v)| v.clone());
                    self.tag_type = if self.tag == b"form" { TAG_FORM } else { 0 };
                    out.extend_from_slice(&b[i..e]);
                    i = e;
                    self.state = if self.lookup.is_some() { 2 } else { 0 };
                }
                2 => {
                    // STATE_NEXT_ARG: ">" ends the tag, alpha starts an arg
                    while i < n && matches!(b[i], b' ' | 0x0b | b'\r' | b'\t' | b'\n') {
                        out.push(b[i]);
                        i += 1;
                    }
                    if i >= n {
                        break;
                    }
                    if b[i] == b'/' && i + 1 < n && b[i + 1] == b'>' {
                        out.extend_from_slice(b"/>");
                        i += 2;
                        self.handle_form(&mut out, vm);
                        self.state = 0;
                    } else if b[i] == b'>' {
                        out.push(b'>');
                        i += 1;
                        self.handle_form(&mut out, vm);
                        self.state = 0;
                    } else if b[i].is_ascii_alphabetic() {
                        self.state = 3;
                    } else {
                        out.push(b[i]);
                        i += 1;
                        self.state = 0;
                    }
                }
                3 => {
                    // STATE_ARG: an attribute name
                    let mut e = i;
                    while e < n && (b[e].is_ascii_alphabetic() || b[e] == b'-') {
                        e += 1;
                    }
                    if e == i {
                        out.push(b[i]);
                        i += 1;
                        self.state = 2;
                        continue;
                    }
                    self.arg = b[i..e].to_vec();
                    self.attr_type =
                        if self.tag_type == TAG_FORM && self.arg.eq_ignore_ascii_case(b"action") {
                            ATTR_ACTION
                        } else {
                            0
                        };
                    out.extend_from_slice(&b[i..e]);
                    i = e;
                    self.state = 4;
                }
                4 => {
                    // STATE_BEFORE_VAL: spaces "=" spaces; else back to NEXT_ARG
                    let mut p = i;
                    while p < n && b[p] == b' ' {
                        p += 1;
                    }
                    if p < n && b[p] == b'=' {
                        p += 1;
                        while p < n && b[p] == b' ' {
                            p += 1;
                        }
                        out.extend_from_slice(&b[i..p]);
                        i = p;
                        self.state = 5;
                    } else {
                        self.state = 2;
                    }
                }
                _ => {
                    // STATE_VAL: a quoted or a bare value
                    let quote = matches!(b[i], b'"' | b'\'');
                    let (vs, ve, next) = if quote {
                        match b[i + 1..].iter().position(|&c| c == b[i] || c == b'>') {
                            Some(p) if b[i + 1 + p] == b[i] => (i + 1, i + 1 + p, i + 2 + p),
                            // unterminated: keep it for the next chunk
                            _ => break,
                        }
                    } else {
                        let e = b[i..]
                            .iter()
                            .position(|&c| {
                                matches!(c, b' ' | b'\r' | b'\t' | b'\n' | b'>' | b'"' | b'\'')
                            })
                            .map_or(n, |p| i + p);
                        if e == i {
                            out.push(b[i]);
                            i += 1;
                            self.state = 2;
                            continue;
                        }
                        (i, e, e)
                    };
                    let val = b[vs..ve].to_vec();
                    let patched = if self
                        .lookup
                        .as_deref()
                        .is_some_and(|l| l.eq_ignore_ascii_case(&self.arg))
                    {
                        let mut v = Vec::new();
                        self.append_modified_url(&val, &sep, &mut v, vm);
                        v
                    } else {
                        val.clone()
                    };
                    if self.tag_type == TAG_FORM && self.attr_type == ATTR_ACTION {
                        self.attr_val = val;
                    }
                    if quote {
                        out.push(b[vs - 1]);
                        out.extend_from_slice(&patched);
                        out.push(b[vs - 1]);
                    } else {
                        out.extend_from_slice(&patched);
                    }
                    i = next;
                    self.state = 2;
                }
            }
        }
        if i < n {
            self.buf = b[i..].to_vec();
        }
        if flush {
            out.extend_from_slice(&self.buf);
            self.buf.clear();
        }
        out
    }
}

/// `php_url_scanner_add_var_impl(name, value, encode = 1)`.
pub fn add_var(vm: &mut Vm, name: &[u8], value: &[u8], is_session: bool) {
    let should_start = {
        let sc = scanner(vm, is_session);
        let start = !sc.active;
        if start {
            *sc = Scanner {
                is_session,
                ..Scanner::default()
            };
            sc.active = true;
        }
        start
    };
    let sep = arg_separator(vm);
    let sname = url_encode(name, true);
    let svalue = url_encode(value, true);
    let hname = super::html::escape_html(vm, name);
    let hvalue = super::html::escape_html(vm, value);
    let sc = scanner(vm, is_session);
    if !sc.url_app.is_empty() {
        sc.url_app.extend_from_slice(&sep);
    }
    sc.url_app.extend_from_slice(&sname);
    sc.url_app.push(b'=');
    sc.url_app.extend_from_slice(&svalue);
    sc.form_app
        .extend_from_slice(b"<input type=\"hidden\" name=\"");
    sc.form_app.extend_from_slice(&hname);
    sc.form_app.extend_from_slice(b"\" value=\"");
    sc.form_app.extend_from_slice(&hvalue);
    sc.form_app.extend_from_slice(b"\" />");
    if should_start {
        // php_output_start_internal("URL-Rewriter", 0, STDFLAGS); bit 0x10000
        // (ours) marks the session-enabled rewriter for the handler
        let session_bit = if is_session { 0x10000 } else { 0 };
        vm.ob_start(None, 0, 0x70 | session_bit, ZStr::from("URL-Rewriter"));
    }
}

/// `php_url_scanner_reset_vars_impl`.
pub fn reset_vars(vm: &mut Vm, is_session: bool) {
    let sc = scanner(vm, is_session);
    sc.url_app.clear();
    sc.form_app.clear();
}

/// `php_url_scanner_session_handler_impl`: rewrite one buffer of output.
pub fn handler(data: &[u8], flush: bool, vm: &mut Vm, is_session: bool) -> Vec<u8> {
    let sc = if is_session {
        std::mem::take(&mut vm.ext.session_scanner)
    } else {
        std::mem::take(&mut vm.ext.output_scanner)
    };
    let mut sc = sc;
    let out = if sc.url_app.is_empty() {
        // no rewrite vars: only a buffered tail is carried over
        let mut v = std::mem::take(&mut sc.buf);
        v.extend_from_slice(data);
        v
    } else {
        sc.scan(data, flush, vm)
    };
    if is_session {
        vm.ext.session_scanner = sc;
    } else {
        vm.ext.output_scanner = sc;
    }
    out
}
