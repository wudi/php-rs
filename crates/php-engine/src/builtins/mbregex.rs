//! Multibyte regular expressions following `php_mbregex.c`. The Rust
//! engine reports capture spans as byte offsets in the original encoding.

use crate::args::Arguments as CallArgs;
use ferroni::error::RegexError;
use ferroni::oniguruma::{
    ONIG_MISMATCH, OnigOptionType as Options, OnigRegion, OnigSyntaxType, RegexType,
};
use ferroni::regenc::OnigEncoding;
use ferroni::{regcomp, regerror, regexec, regsyntax};

mod encoding;
mod limits;
mod tables;
use encoding::{Encoding, SingleByte};
use std::borrow::Cow;

use super::mbstring::{self, Enc};
use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

const IGNORECASE: u32 = Options::IGNORECASE.bits();
const EXTEND: u32 = Options::EXTEND.bits();
const MULTILINE: u32 = Options::MULTILINE.bits();
const SINGLELINE: u32 = Options::SINGLELINE.bits();
const FIND_LONGEST: u32 = Options::FIND_LONGEST.bits();
const FIND_NOT_EMPTY: u32 = Options::FIND_NOT_EMPTY.bits();

/// `enc_name_map`: the names each Oniguruma encoding answers to; the first
/// name is what `mb_regex_encoding()` reports.
static ENC_MAP: &[(&[&str], OnigEncoding)] = &[
    (
        &["ASCII", "US-ASCII", "US_ASCII", "ISO646"],
        &Encoding::Ascii,
    ),
    (
        &["ISO-8859-1", "ISO8859-1"],
        &Encoding::Single(&tables::ISO_8859_1),
    ),
    (
        &["ISO-8859-2", "ISO8859-2"],
        &Encoding::Single(&tables::ISO_8859_2),
    ),
    (
        &["ISO-8859-3", "ISO8859-3"],
        &Encoding::Single(&tables::ISO_8859_3),
    ),
    (
        &["ISO-8859-4", "ISO8859-4"],
        &Encoding::Single(&tables::ISO_8859_4),
    ),
    (
        &["ISO-8859-5", "ISO8859-5"],
        &Encoding::Single(&tables::ISO_8859_5),
    ),
    (
        &["ISO-8859-6", "ISO8859-6"],
        &Encoding::Single(&tables::ISO_8859_6),
    ),
    (
        &["ISO-8859-7", "ISO8859-7"],
        &Encoding::Single(&tables::ISO_8859_7),
    ),
    (
        &["ISO-8859-8", "ISO8859-8"],
        &Encoding::Single(&tables::ISO_8859_8),
    ),
    (
        &["ISO-8859-9", "ISO8859-9"],
        &Encoding::Single(&tables::ISO_8859_9),
    ),
    (
        &["ISO-8859-10", "ISO8859-10"],
        &Encoding::Single(&tables::ISO_8859_10),
    ),
    (
        &["ISO-8859-13", "ISO8859-13"],
        &Encoding::Single(&tables::ISO_8859_13),
    ),
    (
        &["ISO-8859-14", "ISO8859-14"],
        &Encoding::Single(&tables::ISO_8859_14),
    ),
    (
        &["ISO-8859-15", "ISO8859-15"],
        &Encoding::Single(&tables::ISO_8859_15),
    ),
    (
        &["ISO-8859-16", "ISO8859-16"],
        &Encoding::Single(&tables::ISO_8859_16),
    ),
    (&["UTF-8", "UTF8"], &ferroni::encodings::ONIG_ENCODING_UTF8),
    (
        &["UTF-16", "UTF-16BE"],
        &ferroni::encodings::ONIG_ENCODING_UTF8,
    ),
    (&["UTF-16LE"], &ferroni::encodings::ONIG_ENCODING_UTF8),
    (
        &["UCS-4", "UTF-32", "UTF-32BE"],
        &ferroni::encodings::ONIG_ENCODING_UTF8,
    ),
    (
        &["UCS-4LE", "UTF-32LE"],
        &ferroni::encodings::ONIG_ENCODING_UTF8,
    ),
    (
        &["EUC-JP", "EUCJP", "X-EUC-JP", "UJIS", "EUCJP-WIN"],
        &Encoding::EucJp,
    ),
    (&["EUC-TW", "EUCTW", "EUC_TW"], &Encoding::EucTw),
    (&["EUC-KR", "EUCKR", "EUC_KR"], &Encoding::EucKr),
    (
        &["EUC-CN", "EUCCN", "EUC_CN", "GB-2312", "GB2312"],
        &Encoding::EucCn,
    ),
    (
        &[
            "SJIS",
            "CP932",
            "MS932",
            "SHIFT_JIS",
            "SJIS-WIN",
            "WINDOWS-31J",
        ],
        &Encoding::Sjis,
    ),
    (
        &["KOI8R", "KOI8-R", "KOI-8R"],
        &Encoding::Single(&tables::KOI8_R),
    ),
    (
        &["BIG5", "BIG-5", "BIGFIVE", "CN-BIG5", "BIG-FIVE"],
        &Encoding::Big5,
    ),
];

fn enc_index(name: &[u8]) -> Option<usize> {
    let s = std::str::from_utf8(name).ok()?;
    ENC_MAP
        .iter()
        .position(|(names, _)| names.iter().any(|n| n.eq_ignore_ascii_case(s)))
}

/// `_php_mb_regex_mbctype2name`
fn enc_name(i: usize) -> &'static str {
    ENC_MAP[i].0[0]
}

/// `php_mb_regex_set_mbctype`: the name must be known to Oniguruma *and* mbfl.
fn find_encoding(name: &[u8]) -> Option<(usize, Enc)> {
    let i = enc_index(name)?;
    let e = mbstring::lookup(name)?;
    Some((i, e))
}

// --------------------------------------------------------------- options

static SYNTAXES: &[(char, &OnigSyntaxType)] = &[
    ('j', &regsyntax::OnigSyntaxJava),
    ('u', &regsyntax::OnigSyntaxGnuRegex),
    ('g', &regsyntax::OnigSyntaxGrep),
    ('c', &regsyntax::OnigSyntaxEmacs),
    ('r', &regsyntax::OnigSyntaxRuby),
    ('z', &regsyntax::OnigSyntaxPerl),
    ('b', &regsyntax::OnigSyntaxPosixBasic),
    ('d', &regsyntax::OnigSyntaxPosixExtended),
];
const SYNTAX_RUBY: usize = 4;

/// `_php_mb_regex_init_options`; None means a ValueError was raised.
fn parse_options(vm: &mut Vm, s: &[u8], base: u32) -> Option<(u32, usize)> {
    let mut o = base;
    let mut syntax = SYNTAX_RUBY;
    for &c in s {
        o |= match c {
            b'i' => IGNORECASE,
            b'x' => EXTEND,
            b'm' => MULTILINE,
            b's' => SINGLELINE,
            b'p' => MULTILINE | SINGLELINE,
            b'l' => FIND_LONGEST,
            b'n' => FIND_NOT_EMPTY,
            _ => match SYNTAXES.iter().position(|&(ch, _)| ch as u8 == c) {
                Some(i) => {
                    syntax = i;
                    0
                }
                None => {
                    let mut m = b"Option \"".to_vec();
                    m.push(c);
                    m.extend_from_slice(b"\" is not supported");
                    vm.throw_error_bytes("ValueError", &m);
                    return None;
                }
            },
        };
    }
    Some((o, syntax))
}

/// `_php_mb_regex_get_option_string`
fn option_string(opts: u32, syntax: usize) -> String {
    let mut s = String::new();
    if opts & IGNORECASE != 0 {
        s.push('i');
    }
    if opts & EXTEND != 0 {
        s.push('x');
    }
    if opts & (MULTILINE | SINGLELINE) == (MULTILINE | SINGLELINE) {
        s.push('p');
    } else {
        if opts & MULTILINE != 0 {
            s.push('m');
        }
        if opts & SINGLELINE != 0 {
            s.push('s');
        }
    }
    if opts & FIND_LONGEST != 0 {
        s.push('l');
    }
    if opts & FIND_NOT_EMPTY != 0 {
        s.push('n');
    }
    s.push(SYNTAXES[syntax].0);
    s
}

struct Regex {
    inner: RegexType,
    wide: Option<Enc>,
    run: Option<limits::Run>,
    cjk: bool,
}

// Ferroni's Unicode character classes are compiled for UTF-8. For wide
// subjects, index UTF-8 character boundaries once per operation so repeated
// searches and replacements can still address the original PHP string.
struct Subject<'a> {
    bytes: Cow<'a, [u8]>,
    offsets: Vec<(usize, usize)>,
}

impl<'a> Subject<'a> {
    fn new(re: &Regex, s: &'a [u8]) -> Self {
        let Some(enc) = re.wide else {
            return Self {
                bytes: Cow::Borrowed(s),
                offsets: Vec::new(),
            };
        };
        let mut text = String::new();
        let mut offsets = Vec::new();
        for unit in mbstring::units(enc, s) {
            offsets.push((text.len(), unit.start));
            text.push(char::from_u32(unit.cp).unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        offsets.push((text.len(), s.len()));
        Self {
            bytes: Cow::Owned(text.into_bytes()),
            offsets,
        }
    }

    fn start(&self, pos: usize) -> Option<usize> {
        if self.offsets.is_empty() {
            return (pos <= self.bytes.len()).then_some(pos);
        }
        self.offsets
            .get(self.offsets.partition_point(|&(_, byte)| byte < pos))
            .map(|&(index, _)| index)
    }

    fn remap(&self, mut region: OnigRegion) -> Regs {
        if !self.offsets.is_empty() {
            for pos in region.beg.iter_mut().chain(&mut region.end) {
                if *pos >= 0 {
                    let i = self
                        .offsets
                        .partition_point(|&(index, _)| index < *pos as usize);
                    *pos = self.offsets.get(i).map_or(-1, |&(_, byte)| byte as i32);
                }
            }
        }
        Regs(region)
    }
}

struct Regs(OnigRegion);

impl Regs {
    fn num(&self) -> usize {
        self.0.num_regs as usize
    }

    fn span(&self, i: usize) -> (i32, i32) {
        (self.0.beg[i], self.0.end[i])
    }
}

fn limits(vm: &Vm) -> (i64, i64) {
    let get = |name: &[u8], def: i64| match vm.ini.get(name) {
        Some(v) => to_long(&Zval::Str(v.clone())),
        None => def,
    };
    (
        get(b"mbstring.regex_stack_limit", 100000),
        get(b"mbstring.regex_retry_limit", 1000000),
    )
}

fn match_params(vm: &Vm, re: &Regex, anchored: bool) -> (regexec::OnigMatchParam, u32) {
    let (stack, retry) = limits(vm);
    let mut params = regexec::onig_new_match_param();
    // mb_ereg_match only applies positive limits. Searches also accept
    // zero (unlimited) and UINT_MAX.
    let fits = |v: i64| {
        if anchored {
            v > 0 && v < i64::from(u32::MAX)
        } else {
            u32::try_from(v).is_ok()
        }
    };
    if fits(stack) {
        params.match_stack_limit = stack as u32;
    }
    if fits(retry) {
        params.retry_limit_in_match = retry as u64;
    }
    let limit = params.match_stack_limit;
    if let Some(run) = re.run {
        params.match_stack_limit = run.engine_limit(limit);
    }
    (params, limit)
}

fn search(
    vm: &Vm,
    re: &Regex,
    subject: &Subject<'_>,
    start: usize,
) -> Result<Option<Regs>, String> {
    let Some(start) = subject.start(start) else {
        return Ok(None);
    };
    let s = &subject.bytes;
    let enc = regexec::onig_get_encoding(&re.inner);
    let (params, limit) = match_params(vm, re, false);
    let mut from = start;
    loop {
        let (result, region) = regexec::onig_search_with_param(
            &re.inner,
            s,
            s.len(),
            from,
            s.len(),
            Some(OnigRegion::new()),
            Options::NONE,
            &params,
        );
        match result {
            ONIG_MISMATCH => return Ok(None),
            ..0 => return Err(regerror::onig_error_code_to_str(result, None)),
            _ => {}
        }
        // An end-anchor optimization can start at end - max_width,
        // inside a multibyte character. Retry at the next boundary.
        let pos = result as usize;
        if re.cjk {
            let head = enc.left_adjust_char_head(start, pos, s);
            if head < pos {
                from = head + enc.mbc_enc_len(&s[head..]);
                continue;
            }
        }
        if let (Some(run), Some(region)) = (re.run, &region)
            && let Some(bytes) = s.get(pos..region.end[0] as usize)
            && run.exceeds(limit, enc, bytes)
        {
            return Err(regerror::onig_error_code_to_str(
                ferroni::oniguruma::ONIGERR_MATCH_STACK_LIMIT_OVER,
                None,
            ));
        }
        return Ok(region.map(|region| subject.remap(region)));
    }
}

/// `php_mbregex_compile_pattern`
fn compile(vm: &mut Vm, pat: &[u8], opts: u32, syntax: usize, ei: usize) -> Option<Box<Regex>> {
    let f = vm.current_function_name();
    if !mbstring::valid(vm.ext.mb_regex.enc_mbfl, pat) {
        vm.warn(format!(
            "{f}(): Pattern is not valid under {} encoding",
            enc_name(ei)
        ));
        return None;
    }
    let wide = match enc_name(ei) {
        "UTF-16" => mbstring::lookup(b"UTF-16BE"),
        "UCS-4" => mbstring::lookup(b"UTF-32BE"),
        "UTF-16LE" => mbstring::lookup(b"UTF-16LE"),
        "UCS-4LE" => mbstring::lookup(b"UTF-32LE"),
        _ => None,
    };
    let converted;
    let pattern = if let Some(enc) = wide {
        converted = mbstring::convert_script(enc, mbstring::lookup(b"UTF-8").unwrap(), pat);
        converted.as_slice()
    } else {
        pat
    };
    let enc = ENC_MAP[ei].1;
    let compile = |bytes: &[u8]| {
        regcomp::onig_new(
            bytes,
            Options::from_bits_retain(opts),
            enc,
            SYNTAXES[syntax].1,
        )
    };
    let mut reg = match compile(pattern) {
        Ok(reg) => reg,
        Err(err) => {
            let message = match err {
                RegexError::Syntax { message, .. }
                | RegexError::Encoding { message, .. }
                | RegexError::InternalBug { message, .. } => message,
                _ => err.to_string(),
            };
            vm.warn(format!("{f}(): mbregex compile err: {message}"));
            return None;
        }
    };
    // php_mbregex_compile_pattern: a cache hit on the same pattern compiled
    // with other options replaces the regex MBREX(search_re) points at
    if let Some((p, o, s, e)) = &vm.ext.mb_regex.search_re_key
        && p.as_slice() == pat
        && (*o, *s, *e) != (opts, syntax, ei)
    {
        vm.ext.mb_regex.search_re = None;
        vm.ext.mb_regex.search_re_key = None;
        vm.ext.mb_regex.search_regs = None;
    }
    let run = if syntax == SYNTAX_RUBY && opts & EXTEND == 0 {
        let run = limits::Run::parse(pattern, enc);
        // Compile the original first for diagnostics and fall back to it
        // if the additional grouping exceeds the compiler's depth limit.
        if run.is_none()
            && let Some(expanded) = limits::expand_classes(pattern)
            && let Ok(explicit) = compile(&expanded)
        {
            reg = explicit;
        }
        run
    } else {
        None
    };
    let cjk = enc.max_enc_len() > 1 && enc.name() != "UTF-8";
    Some(Box::new(Regex {
        inner: reg,
        wide,
        run,
        cjk,
    }))
}

// ------------------------------------------------------------ VM state

/// MBREX(*): the mbregex half of MBSTRG.
pub struct RegexState {
    /// MBREX(current_mbctype)
    enc: usize,
    /// MBREX(current_mbctype_mbfl_encoding)
    enc_mbfl: Enc,
    opts: u32,
    syntax: usize,
    /// MBREX(search_re)
    search_re: Option<Box<Regex>>,
    /// Pattern/options behind `search_re`: php-src's ht_rc cache drops
    /// MBREX(search_re) when a pattern is recompiled with other options
    /// (bug #72399).
    search_re_key: Option<(Vec<u8>, u32, usize, usize)>,
    /// MBREX(search_str)
    search_str: Option<Vec<u8>>,
    /// MBREX(search_pos)
    search_pos: usize,
    /// MBREX(search_regs)
    search_regs: Option<Regs>,
}

impl Default for RegexState {
    fn default() -> Self {
        RegexState {
            enc: enc_index(b"UTF-8").unwrap(),
            enc_mbfl: mbstring::lookup(b"UTF-8").unwrap(),
            opts: MULTILINE | SINGLELINE,
            syntax: SYNTAX_RUBY,
            search_re: None,
            search_re_key: None,
            search_str: None,
            search_pos: 0,
            search_regs: None,
        }
    }
}

/// MBREX(current_mbctype), MBREX(current_mbctype_mbfl_encoding),
/// MBREX(regex_default_options), MBREX(regex_default_syntax)
fn defaults(vm: &Vm) -> (usize, Enc, u32, usize) {
    let st = &vm.ext.mb_regex;
    (st.enc, st.enc_mbfl, st.opts, st.syntax)
}

fn bytes_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    match a.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

/// a `?string $x = null` argument: None when absent or null
fn opt_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Option<Vec<u8>> {
    if !has_arg(a, i) {
        return None;
    }
    match arg(a, i) {
        Zval::Null => None,
        Zval::Str(s) => Some(s.to_vec()),
        v => Some(vm.zval_to_bytes_silent(&v)),
    }
}

fn set_ref(v: &Zval, val: Zval) {
    if let Zval::Ref(r) = v {
        r.set(val);
    }
}

// ------------------------------------------------------- named subpatterns

fn add_names(re: &Regex, regs: &Regs, s: &[u8], groups: &mut ZArray) {
    // For duplicate names PHP uses the last participating group.
    let mut names = Vec::new();
    regexec::onig_foreach_name(&re.inner, |name, numbers| {
        if let Ok(index) = regexec::onig_name_to_backref_number(&re.inner, name, Some(&regs.0)) {
            let name = if let Some(enc) = re.wide {
                ZStr::new(mbstring::convert_script(
                    mbstring::lookup(b"UTF-8").unwrap(),
                    enc,
                    name,
                ))
            } else {
                ZStr::from_slice(name)
            };
            let hash = name
                .iter()
                .fold(0u32, |h, &b| h.wrapping_mul(997).wrapping_add(u32::from(b)));
            names.push((
                numbers[0],
                hash.wrapping_add(hash >> 5),
                name,
                index as usize,
            ));
        }
        0
    });
    names.sort_unstable_by_key(|item| item.0);
    // onig_foreach_name visits hash buckets in order, with each new entry
    // prepended. A resize reinserts the existing entries in traversal order
    // before adding the next batch of names (st.c: ADD_DIRECT and rehash).
    // The last size covers the matcher's 32767 capture limit.
    for bins in [11, 19, 37, 67, 131, 283, 521, 1033, 2053, 4099, 8219] {
        let count = names.len().min(6 * bins);
        let batch = &mut names[..count];
        batch.reverse();
        batch.sort_by_key(|item| item.1 as usize % bins);
        if count == names.len() {
            break;
        }
    }
    for (_, _, name, index) in names {
        let (beg, end) = regs.span(index);
        let value = if beg >= 0 && beg < end && end as usize <= s.len() {
            Zval::Str(ZStr::from_slice(&s[beg as usize..end as usize]))
        } else {
            Zval::Bool(false)
        };
        groups.set(Key::Str(name), value);
    }
}

// -------------------------------------------------------------- functions

fn mb_regex_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match opt_arg(vm, a, 0) {
        None => Zval::Str(ZStr::from(enc_name(vm.ext.mb_regex.enc))),
        Some(name) => match find_encoding(&name) {
            Some((i, e)) => {
                let st = &mut vm.ext.mb_regex;
                st.enc = i;
                st.enc_mbfl = e;
                Zval::Bool(true)
            }
            None => {
                vm.value_error(format!(
                    "mb_regex_encoding(): Argument #1 ($encoding) must be a valid encoding, \"{}\" given",
                    String::from_utf8_lossy(&name)
                ));
                Zval::Bool(false)
            }
        },
    }
}

fn mb_regex_set_options(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let (_, _, opts, syntax) = defaults(vm);
    let Some(s) = opt_arg(vm, a, 0) else {
        return Zval::Str(ZStr::from(option_string(opts, syntax)));
    };
    let Some((o, syn)) = parse_options(vm, &s, 0) else {
        return Zval::Null;
    };
    let st = &mut vm.ext.mb_regex;
    st.opts = o;
    st.syntax = syn;
    Zval::Str(ZStr::from(option_string(opts, syntax)))
}

/// `_php_mb_regex_ereg_exec`
fn ereg(vm: &mut Vm, a: &mut CallArgs, icase: bool) -> Zval {
    let pat = bytes_arg(vm, a, 0);
    let (ei, enc, mut opts, syntax) = defaults(vm);
    if pat.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if icase {
        opts |= IGNORECASE;
    }
    let matches = a.get(2).as_deref().filter(|v| v.is_ref()).cloned();
    if let Some(m) = &matches {
        set_ref(m, Zval::new_arr());
    }
    let s = bytes_arg(vm, a, 1);
    if !mbstring::valid(enc, &s) {
        return Zval::Bool(false);
    }
    let Some(re) = compile(vm, &pat, opts, syntax, ei) else {
        return Zval::Bool(false);
    };
    let Ok(Some(regs)) = search(vm, &re, &Subject::new(&re, &s), 0) else {
        return Zval::Bool(false);
    };
    if let Some(m) = matches {
        let mut arr = ZArray::new();
        for i in 0..regs.num() {
            let (beg, end) = regs.span(i);
            let v = if beg >= 0 && beg < end && (end as usize) <= s.len() {
                Zval::Str(ZStr::new(s[beg as usize..end as usize].to_vec()))
            } else {
                Zval::Bool(false)
            };
            arr.set(Key::Int(i as i64), v);
        }
        add_names(&re, &regs, &s, &mut arr);
        set_ref(&m, Zval::arr(arr));
    }
    Zval::Bool(true)
}

fn mb_ereg(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg(vm, a, false)
}

fn mb_eregi(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg(vm, a, true)
}

/// `_php_mb_regex_ereg_replace_exec`
fn ereg_replace(vm: &mut Vm, a: &mut CallArgs, icase: bool, is_callable: bool) -> Zval {
    let f = vm.current_function_name();
    let pat = bytes_arg(vm, a, 0);
    let (ei, enc, dopts, dsyntax) = defaults(vm);
    let mut opts = if icase { IGNORECASE } else { 0 };
    let syntax;
    let call = if is_callable {
        let cb = arg(a, 1);
        let fi = vm.caller_frame_idx();
        match vm.callable_to_call(fi, &cb, false) {
            Some(c) => Some(c),
            None => return Zval::Null,
        }
    } else {
        None
    };
    let repl = if is_callable {
        Vec::new()
    } else {
        bytes_arg(vm, a, 1)
    };
    let s = bytes_arg(vm, a, 2);
    match opt_arg(vm, a, 3) {
        Some(o) => match parse_options(vm, &o, opts) {
            Some((o, syn)) => {
                opts = o;
                syntax = syn;
            }
            None => return Zval::Null,
        },
        None => {
            opts |= dopts;
            syntax = dsyntax;
        }
    }
    if !mbstring::valid(enc, &s) {
        return Zval::Null;
    }
    let Some(re) = compile(vm, &pat, opts, syntax, ei) else {
        return Zval::Bool(false);
    };

    let mut out: Vec<u8> = Vec::new();
    let mut next_check = 65536usize;
    let mut pos = 0usize;
    let subject = Subject::new(&re, &s);
    loop {
        match search(vm, &re, &subject, pos) {
            Err(err) => {
                vm.warn(format!(
                    "{f}(): mbregex search failure in php_mbereg_replace_exec(): {}",
                    err
                ));
                return Zval::Bool(false);
            }
            Ok(None) => {
                if pos < s.len() {
                    out.extend_from_slice(&s[pos..]);
                }
                break;
            }
            Ok(Some(regs)) => {
                let (b0, e0) = regs.span(0);
                out.extend_from_slice(&s[pos..b0 as usize]);
                if let Some(call) = &call {
                    let mut subpats = ZArray::new();
                    for i in 0..regs.num() {
                        let (beg, end) = regs.span(i);
                        let v = if beg >= 0 {
                            ZStr::new(s[beg as usize..end as usize].to_vec())
                        } else {
                            ZStr::new(Vec::new())
                        };
                        subpats.push(Zval::Str(v));
                    }
                    add_names(&re, &regs, &s, &mut subpats);
                    let r =
                        vm.invoke_call(super::array::clone_call(call), vec![Zval::arr(subpats)]);
                    match r {
                        Some(v) if vm.exception.is_none() => {
                            if let Some(st) = vm.to_zstr(&v.deref()) {
                                out.extend_from_slice(&st);
                            }
                            // a throwing callback aborts the replacement instead of
                            // feeding the rest of the subject through unchanged
                            if vm.exception.is_some() {
                                return Zval::Str(ZStr::new(out));
                            }
                        }
                        _ => {}
                    }
                } else {
                    substitute(&mut out, &s, &repl, &re, &regs, enc);
                }
                let n = e0 as usize;
                if pos < n {
                    pos = n;
                } else {
                    if pos < s.len() {
                        out.push(s[pos]);
                    }
                    pos += 1;
                }
            }
        }
        if out.len() >= next_check {
            if crate::mem::demand_string_bytes(out.len()) {
                return Zval::Null;
            }
            next_check = out.len().saturating_add(65536);
        }
    }
    if crate::mem::demand_string_bytes(out.len()) {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(out))
}

fn mb_ereg_replace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_replace(vm, a, false, false)
}

fn mb_eregi_replace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_replace(vm, a, true, false)
}

fn mb_ereg_replace_callback(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_replace(vm, a, false, true)
}

/// `mb_regex_substitute`
fn substitute(out: &mut Vec<u8>, s: &[u8], repl: &[u8], re: &Regex, regs: &Regs, enc: Enc) {
    let eos = repl.len();
    let named_only = !regexec::onig_noname_group_capture_is_active(&re.inner);
    let mut p = 0usize;
    while p < eos {
        let clen = mbstring::char_bytes(enc, repl[p]);
        if clen != 1 || repl[p] != b'\\' {
            let end = (p + clen).min(eos);
            out.extend_from_slice(&repl[p..end]);
            p = end;
            continue;
        }
        let sp = p;
        p += 1;
        if p >= eos {
            out.extend_from_slice(&repl[sp..p]);
            continue;
        }
        if mbstring::char_bytes(enc, repl[p]) != 1 {
            out.extend_from_slice(&repl[sp..=p]);
            p += 1;
            continue;
        }
        let mut no: i64 = -1;
        match repl[p] {
            b'0' => {
                no = 0;
                p += 1;
            }
            b'1'..=b'9' => {
                if named_only {
                    p += 1;
                    out.extend_from_slice(&repl[sp..p]);
                    continue;
                }
                no = (repl[p] - b'0') as i64;
                p += 1;
            }
            b'k' => {
                p += 1;
                if p >= eos || (repl[p] != b'<' && repl[p] != b'\'') {
                    // not a backref delimiter
                    let step = mbstring::char_bytes(enc, *repl.get(p).unwrap_or(&0));
                    let e = (p + step).min(eos);
                    out.extend_from_slice(&repl[sp..e]);
                    p = e;
                    continue;
                }
                let delim = if repl[p] == b'<' { b'>' } else { b'\'' };
                let name = p + 1;
                let mut name_end = name;
                let mut maybe_num = true;
                while name_end < eos {
                    let clen = mbstring::char_bytes(enc, repl[name_end]);
                    if clen != 1 {
                        name_end += clen;
                        maybe_num = false;
                        continue;
                    }
                    if repl[name_end] == delim {
                        break;
                    }
                    if maybe_num && !repl[name_end].is_ascii_digit() {
                        maybe_num = false;
                    }
                    name_end += 1;
                }
                if name_end <= name || name_end >= eos {
                    // the backref was empty or the end delimiter is missing
                    p = (name_end + 1).min(eos);
                    out.extend_from_slice(&repl[sp..p]);
                    continue;
                }
                p = name_end + 1;
                let nm = &repl[name..name_end];
                if maybe_num {
                    if named_only {
                        out.extend_from_slice(&repl[sp..p]);
                        continue;
                    }
                    if nm.len() == 1 {
                        no = (nm[0] - b'0') as i64;
                    } else if nm[0] == b'0' {
                        // 01 is not a valid number
                    } else {
                        no = std::str::from_utf8(nm)
                            .ok()
                            .and_then(|t| t.parse().ok())
                            .unwrap_or(-1);
                    }
                } else {
                    no = regexec::onig_name_to_backref_number(&re.inner, nm, Some(&regs.0))
                        .map_or(-1, i64::from);
                }
            }
            _ => {
                // `\` is not an escape character here: `\\1` is `\` then `\1`
                out.extend_from_slice(&repl[sp..p]);
                continue;
            }
        }
        if no < 0 || no as usize >= regs.num() {
            out.extend_from_slice(&repl[sp..p]);
            continue;
        }
        let (beg, end) = regs.span(no as usize);
        if beg >= 0 && beg < end && (end as usize) <= s.len() {
            out.extend_from_slice(&s[beg as usize..end as usize]);
        }
    }
    if p < eos {
        out.extend_from_slice(&repl[p..]);
    }
}

fn mb_split(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let f = vm.current_function_name();
    let pat = bytes_arg(vm, a, 0);
    let s = bytes_arg(vm, a, 1);
    // unsigned in the C code: a negative limit means "no limit"
    let mut count = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        -1
    };
    if count > 0 {
        count -= 1;
    }
    let (ei, enc, opts, syntax) = defaults(vm);
    if !mbstring::valid(enc, &s) {
        return Zval::Bool(false);
    }
    let Some(re) = compile(vm, &pat, opts, syntax, ei) else {
        return Zval::Bool(false);
    };
    let mut out = Vec::new();
    let mut chunk = 0usize;
    let mut pos = 0usize;
    let subject = Subject::new(&re, &s);
    while count != 0 && pos < s.len() {
        let regs = match search(vm, &re, &subject, pos) {
            Ok(Some(regs)) => regs,
            Ok(None) => break,
            Err(err) => {
                vm.warn(format!(
                    "{f}(): mbregex search failure in mbsplit(): {}",
                    err
                ));
                return Zval::Bool(false);
            }
        };
        let (beg, end) = regs.span(0);
        let (beg, end) = (beg as usize, end as usize);
        if pos < end {
            if beg < s.len() && beg >= chunk {
                out.push(Zval::Str(ZStr::new(s[chunk..beg].to_vec())));
                count = count.saturating_sub(1);
            } else {
                vm.warn(format!(
                    "{f}(): mbregex search failure in mbsplit(): internal error"
                ));
                return Zval::Bool(false);
            }
            chunk = end;
            pos = end;
        } else {
            pos += 1;
        }
    }
    if s.len() > chunk {
        out.push(Zval::Str(ZStr::new(s[chunk..].to_vec())));
    } else {
        out.push(Zval::Str(ZStr::new(Vec::new())));
    }
    Zval::arr(ZArray::from_list(out))
}

fn mb_ereg_match(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pat = bytes_arg(vm, a, 0);
    let (ei, enc, dopts, dsyntax) = defaults(vm);
    let (opts, syntax) = match opt_arg(vm, a, 2) {
        Some(o) => match parse_options(vm, &o, 0) {
            Some(v) => v,
            None => return Zval::Null,
        },
        None => (dopts, dsyntax),
    };
    let s = bytes_arg(vm, a, 1);
    if !mbstring::valid(enc, &s) {
        return Zval::Bool(false);
    }
    let Some(re) = compile(vm, &pat, opts, syntax, ei) else {
        return Zval::Bool(false);
    };
    let subject = Subject::new(&re, &s);
    let (params, limit) = match_params(vm, &re, true);
    let (result, _) = regexec::onig_match_with_param(
        &re.inner,
        &subject.bytes,
        subject.bytes.len(),
        0,
        None,
        Options::NONE,
        &params,
    );
    Zval::Bool(
        result >= 0
            && !re.run.is_some_and(|run| {
                run.exceeds(
                    limit,
                    regexec::onig_get_encoding(&re.inner),
                    &subject.bytes[..result as usize],
                )
            }),
    )
}

/// `_php_mb_regex_ereg_search_exec`
fn ereg_search(vm: &mut Vm, a: &mut CallArgs, mode: u8) -> Zval {
    let f = vm.current_function_name();
    let (ei, _, dopts, dsyntax) = defaults(vm);
    let pat = opt_arg(vm, a, 0);
    let opts = match opt_arg(vm, a, 1) {
        Some(o) => match parse_options(vm, &o, 0) {
            Some(v) => v,
            None => return Zval::Null,
        },
        None => (dopts, dsyntax),
    };
    vm.ext.mb_regex.search_regs = None;
    if let Some(p) = &pat {
        let re = compile(vm, p, opts.0, opts.1, ei);
        vm.ext.mb_regex.search_re = re;
        vm.ext.mb_regex.search_re_key = vm
            .ext
            .mb_regex
            .search_re
            .is_some()
            .then(|| (p.clone(), opts.0, opts.1, ei));
        if vm.ext.mb_regex.search_re.is_none() {
            return Zval::Bool(false);
        }
    }
    if vm.ext.mb_regex.search_re.is_none() {
        vm.throw_error("Error", "No pattern was provided");
        return Zval::Null;
    }
    let Some(s) = vm.ext.mb_regex.search_str.clone() else {
        vm.throw_error("Error", "No string was provided");
        return Zval::Null;
    };
    let pos = vm.ext.mb_regex.search_pos;
    let len = s.len();
    let re = vm.ext.mb_regex.search_re.as_ref().unwrap();
    let regs = match search(vm, re, &Subject::new(re, &s), pos) {
        Ok(Some(regs)) => regs,
        Ok(None) => {
            vm.ext.mb_regex.search_pos = len;
            return Zval::Bool(false);
        }
        Err(err) => {
            vm.warn(format!(
                "{f}(): mbregex search failure in mbregex_search(): {}",
                err
            ));
            return Zval::Bool(false);
        }
    };
    let v = match mode {
        1 => {
            let (beg, end) = regs.span(0);
            Zval::arr(ZArray::from_list(vec![
                Zval::Long(beg as i64),
                Zval::Long((end - beg) as i64),
            ]))
        }
        2 => {
            let mut arr = ZArray::new();
            for i in 0..regs.num() {
                let (beg, end) = regs.span(i);
                let v = if beg >= 0 && beg <= end && (end as usize) <= len {
                    Zval::Str(ZStr::new(s[beg as usize..end as usize].to_vec()))
                } else {
                    Zval::Bool(false)
                };
                arr.set(Key::Int(i as i64), v);
            }
            add_names(re, &regs, &s, &mut arr);
            Zval::arr(arr)
        }
        _ => Zval::Bool(true),
    };
    let end = regs.span(0).1;
    vm.ext.mb_regex.search_pos = if (pos as i64) <= end as i64 {
        end as usize
    } else {
        pos + 1
    };
    vm.ext.mb_regex.search_regs = Some(regs);
    v
}

fn mb_ereg_search(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_search(vm, a, 0)
}

fn mb_ereg_search_pos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_search(vm, a, 1)
}

fn mb_ereg_search_regs(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ereg_search(vm, a, 2)
}

fn mb_ereg_search_init(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let (ei, enc, dopts, dsyntax) = defaults(vm);
    let s = bytes_arg(vm, a, 0);
    let pat = opt_arg(vm, a, 1);
    let opts = match opt_arg(vm, a, 2) {
        Some(o) => match parse_options(vm, &o, 0) {
            Some(v) => v,
            None => return Zval::Null,
        },
        None => (dopts, dsyntax),
    };
    if pat.as_ref().is_some_and(|p| p.is_empty()) {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    if let Some(p) = &pat {
        let re = compile(vm, p, opts.0, opts.1, ei);
        vm.ext.mb_regex.search_re = re;
        vm.ext.mb_regex.search_re_key = vm
            .ext
            .mb_regex
            .search_re
            .is_some()
            .then(|| (p.clone(), opts.0, opts.1, ei));
        if vm.ext.mb_regex.search_re.is_none() {
            return Zval::Bool(false);
        }
    }
    let st = &mut vm.ext.mb_regex;
    st.search_str = Some(s.clone());
    st.search_regs = None;
    if mbstring::valid(enc, &s) {
        st.search_pos = 0;
        Zval::Bool(true)
    } else {
        st.search_pos = s.len();
        Zval::Bool(false)
    }
}

fn mb_ereg_search_getregs(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if vm.ext.mb_regex.search_regs.is_none() || vm.ext.mb_regex.search_str.is_none() {
        return Zval::Bool(false);
    }
    let s = vm.ext.mb_regex.search_str.clone().unwrap();
    let len = s.len();
    let mut arr = ZArray::new();
    let regs = vm.ext.mb_regex.search_regs.as_ref().unwrap();
    for i in 0..regs.num() {
        let (beg, end) = regs.span(i);
        let v = if beg >= 0 && beg <= end && (end as usize) <= len {
            Zval::Str(ZStr::new(s[beg as usize..end as usize].to_vec()))
        } else {
            Zval::Bool(false)
        };
        arr.set(Key::Int(i as i64), v);
    }
    if let Some(re) = vm.ext.mb_regex.search_re.as_ref() {
        add_names(re, regs, &s, &mut arr);
    }
    Zval::arr(arr)
}

fn mb_ereg_search_getpos(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.mb_regex.search_pos as i64)
}

fn mb_ereg_search_setpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mut pos = to_long(&arg(a, 0));
    let len = vm.ext.mb_regex.search_str.as_ref().map(|s| s.len());
    if pos < 0
        && let Some(len) = len
    {
        pos += len as i64;
    }
    if pos < 0 || len.is_some_and(|len| pos > len as i64) {
        vm.arg_value_error(1, "is out of range");
        return Zval::Null;
    }
    vm.ext.mb_regex.search_pos = pos as usize;
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("mbstring", mb_regex_encoding(
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (bool|string)),
    php_function!("mbstring", mb_regex_set_options(php_param!(options: (null|string) = php_default!(null))) -> string),
    php_function!("mbstring", mb_ereg(
        php_param!(pattern: string),
        php_param!(string: string),
        php_param!(&matches: none = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_eregi(
        php_param!(pattern: string),
        php_param!(string: string),
        php_param!(&matches: none = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_ereg_replace(
        php_param!(pattern: string),
        php_param!(replacement: string),
        php_param!(string: string),
        php_param!(options: (null|string) = php_default!(null))
    ) -> (null|false|string)),
    php_function!("mbstring", mb_eregi_replace(
        php_param!(pattern: string),
        php_param!(replacement: string),
        php_param!(string: string),
        php_param!(options: (null|string) = php_default!(null))
    ) -> (null|false|string)),
    php_function!("mbstring", mb_ereg_replace_callback(
        php_param!(pattern: string),
        php_param!(callback: callable),
        php_param!(string: string),
        php_param!(options: (null|string) = php_default!(null))
    ) -> (null|false|string)),
    php_function!("mbstring", mb_split(
        php_param!(pattern: string),
        php_param!(string: string),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|array)),
    php_function!("mbstring", mb_ereg_match(
        php_param!(pattern: string),
        php_param!(string: string),
        php_param!(options: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_ereg_search(
        php_param!(pattern: (null|string) = php_default!(null)),
        php_param!(options: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_ereg_search_pos(
        php_param!(pattern: (null|string) = php_default!(null)),
        php_param!(options: (null|string) = php_default!(null))
    ) -> (false|array)),
    php_function!("mbstring", mb_ereg_search_regs(
        php_param!(pattern: (null|string) = php_default!(null)),
        php_param!(options: (null|string) = php_default!(null))
    ) -> (false|array)),
    php_function!("mbstring", mb_ereg_search_init(
        php_param!(string: string),
        php_param!(pattern: (null|string) = php_default!(null)),
        php_param!(options: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_ereg_search_getregs() -> (false|array)),
    php_function!("mbstring", mb_ereg_search_getpos() -> int),
    php_function!("mbstring", mb_ereg_search_setpos(php_param!(offset: int)) -> bool),
];

pub fn register(vm: &mut Vm) {
    vm.define_constant(
        ZStr::from("MB_ONIGURUMA_VERSION"),
        Zval::from(regexec::onig_version()),
        true,
    );
}
