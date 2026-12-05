//! RFC 822 / 2822 / 5322 address and header parsing matching PHP `ext-imap`:
//! `imap_rfc822_parse_adrlist`, `imap_rfc822_write_address`, `imap_rfc822_parse_headers`.

use crate::array::{ArrayHandle, Key, ZArray};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::set_std_prop;

/// Parsed RFC 822 address entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Rfc822Address {
    pub personal: Option<String>,
    pub adl: Option<String>,
    pub mailbox: String,
    pub host: Option<String>,
}

impl Rfc822Address {
    pub(super) fn to_php_object(&self, vm: &mut Vm) -> Zval {
        let obj = vm.new_stdclass();
        if let Some(ref p) = self.personal {
            set_std_prop(
                &obj,
                "personal",
                Zval::Str(ZStr::new(p.as_bytes().to_vec())),
            );
        }
        if let Some(ref a) = self.adl {
            set_std_prop(&obj, "adl", Zval::Str(ZStr::new(a.as_bytes().to_vec())));
        }
        set_std_prop(
            &obj,
            "mailbox",
            Zval::Str(ZStr::new(self.mailbox.as_bytes().to_vec())),
        );
        if let Some(ref h) = self.host {
            set_std_prop(&obj, "host", Zval::Str(ZStr::new(h.as_bytes().to_vec())));
        }
        Zval::Obj(obj)
    }

    pub(super) fn format_display(&self) -> String {
        let addr = match (&self.host, self.host.as_deref()) {
            (_, Some(".SYNTAX-ERROR.")) => self.mailbox.clone(),
            (Some(h), _) if !h.is_empty() => format!("{}@{}", self.mailbox, h),
            _ => self.mailbox.clone(),
        };
        match &self.personal {
            Some(p) if !p.is_empty() => format!("{} <{}>", quote_personal(p), addr),
            _ => addr,
        }
    }
}

fn is_rfc822_special(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b':' | b'\\' | b'"' | b'.' | b'[' | b']'
    )
}

fn quote_personal(s: &str) -> String {
    if s.bytes().any(|b| is_rfc822_special(b) || b < 0x20) {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            if ch == '"' || ch == '\\' {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        s.to_owned()
    }
}

fn quote_local_part(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.starts_with('.')
        || s.ends_with('.')
        || s.contains("..")
        || s.bytes()
            .any(|b| b <= 0x20 || b >= 0x7f || (is_rfc822_special(b) && b != b'.'));
    if needs_quote {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            if ch == '"' || ch == '\\' {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        s.to_owned()
    }
}

/// `imap_rfc822_write_address($mailbox, $hostname, $personal)`
pub(super) fn write_address(mailbox: &str, hostname: &str, personal: &str) -> String {
    if hostname.is_empty() {
        return format!("{}:;", quote_personal(mailbox));
    }
    let addr = if mailbox.is_empty() {
        String::new()
    } else {
        format!("{}@{}", quote_local_part(mailbox), hostname)
    };
    if !personal.is_empty() {
        format!("{} <{}>", quote_personal(personal), addr)
    } else {
        addr
    }
}

/// Split an address header string by top-level commas (respecting quotes, comments, angle brackets).
fn split_top_level_commas(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut escape = false;
    let mut paren_depth = 0u32;
    let mut angle_depth = 0u32;
    let mut in_group = false;

    for ch in input.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if in_quote {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_quote = false;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '"' => {
                in_quote = true;
                cur.push(ch);
            }
            '(' => {
                paren_depth += 1;
                cur.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(ch);
            }
            '<' if paren_depth == 0 => {
                angle_depth += 1;
                cur.push(ch);
            }
            '>' if paren_depth == 0 => {
                angle_depth = angle_depth.saturating_sub(1);
                cur.push(ch);
            }
            ':' if paren_depth == 0 && angle_depth == 0 => {
                in_group = true;
                cur.push(ch);
            }
            ';' if paren_depth == 0 && angle_depth == 0 && in_group => {
                in_group = false;
                cur.push(ch);
            }
            ',' if paren_depth == 0 && angle_depth == 0 && !in_group => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_owned());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
    parts
}

fn unquote_string(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let mut out = String::with_capacity(s.len() - 2);
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\'
                && let Some(next) = chars.next()
            {
                out.push(next);
                continue;
            }
            out.push(c);
        }
        out
    } else {
        s.to_owned()
    }
}

/// Extract trailing or embedded RFC 822 comments `(...)` from an address string.
fn strip_comments(s: &str) -> (String, Option<String>) {
    let mut main = String::with_capacity(s.len());
    let mut comment = String::new();
    let mut in_quote = false;
    let mut escape = false;
    let mut depth = 0u32;

    for ch in s.chars() {
        if escape {
            if depth == 0 {
                main.push(ch);
            } else {
                comment.push(ch);
            }
            escape = false;
            continue;
        }
        if in_quote {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_quote = false;
            }
            main.push(ch);
            continue;
        }
        match ch {
            '"' if depth == 0 => {
                in_quote = true;
                main.push(ch);
            }
            '(' => {
                if depth > 0 {
                    comment.push(ch);
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth > 0 {
                    comment.push(ch);
                }
            }
            _ => {
                if depth == 0 {
                    main.push(ch);
                } else {
                    comment.push(ch);
                }
            }
        }
    }
    let c = comment.trim();
    (
        main.trim().to_owned(),
        if c.is_empty() {
            None
        } else {
            Some(c.to_owned())
        },
    )
}

fn parse_single_addr(raw: &str, default_host: &str) -> Vec<Rfc822Address> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }

    // Check for RFC 822 group syntax: `GroupName: addr1, addr2;`
    if let Some(colon) = find_unquoted_char(raw, ':') {
        let before = &raw[..colon];
        let after = &raw[colon + 1..];
        if !before.contains('<') && after.contains(';') {
            let group_name = unquote_string(before.trim());
            let mut out = Vec::new();
            out.push(Rfc822Address {
                personal: None,
                adl: None,
                mailbox: group_name,
                host: None,
            });
            let inner = after.trim().trim_end_matches(';').trim();
            for item in split_top_level_commas(inner) {
                out.extend(parse_single_addr(&item, default_host));
            }
            out.push(Rfc822Address {
                personal: None,
                adl: None,
                mailbox: String::new(),
                host: None,
            });
            return out;
        }
    }

    // Check for angle-bracket form: `[Personal] <[adl:]mailbox[@host]>`
    if let (Some(lt), Some(gt)) = (find_unquoted_char(raw, '<'), raw.rfind('>'))
        && lt < gt
    {
        let personal_raw = raw[..lt].trim();
        let personal = if personal_raw.is_empty() {
            None
        } else {
            Some(unquote_string(personal_raw))
        };
        let inside = raw[lt + 1..gt].trim();
        let (adl, addr_spec) = if let Some(colon) = inside.find(':') {
            (
                Some(inside[..colon].trim().to_owned()),
                inside[colon + 1..].trim(),
            )
        } else {
            (None, inside)
        };
        let (mailbox, host) = split_addr_spec(addr_spec, default_host);
        return vec![Rfc822Address {
            personal,
            adl,
            mailbox,
            host: Some(host),
        }];
    }

    // Plain form: `mailbox[@host] [(Personal)]`
    let (main, comment) = strip_comments(raw);
    let (mailbox, host) = split_addr_spec(&main, default_host);
    vec![Rfc822Address {
        personal: comment,
        adl: None,
        mailbox,
        host: Some(host),
    }]
}

fn find_unquoted_char(s: &str, target: char) -> Option<usize> {
    let mut in_quote = false;
    let mut escape = false;
    let mut paren_depth = 0u32;
    for (idx, ch) in s.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if in_quote {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            c if c == target && paren_depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

fn split_addr_spec(spec: &str, default_host: &str) -> (String, String) {
    let spec = spec.trim();
    if let Some(at) = find_unquoted_char(spec, '@') {
        let local = unquote_string(&spec[..at]);
        let host = spec[at + 1..].trim();
        if host.is_empty() {
            (local, ".SYNTAX-ERROR.".to_owned())
        } else {
            (local, host.to_owned())
        }
    } else {
        (unquote_string(spec), default_host.to_owned())
    }
}

/// `imap_rfc822_parse_adrlist($string, $default_hostname)`
pub(super) fn parse_adrlist(input: &str, default_host: &str) -> Vec<Rfc822Address> {
    let mut out = Vec::new();
    for part in split_top_level_commas(input) {
        out.extend(parse_single_addr(&part, default_host));
    }
    out
}

/// Unfold RFC 822 headers into `(lowercase_name, value)` pairs.
pub(super) fn parse_raw_headers(raw: &str) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in raw.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some(last) = headers.last_mut()
        {
            last.1.push(' ');
            last.1.push_str(line.trim());
            continue;
        }
        if let Some(colon) = line.find(':') {
            let name = line[..colon].trim().to_ascii_lowercase();
            let value = line[colon + 1..].trim().to_owned();
            headers.push((name, value));
        }
    }
    headers
}

fn adrlist_to_zval(vm: &mut Vm, list: &[Rfc822Address]) -> Zval {
    let mut arr = ZArray::with_capacity(list.len());
    for (idx, addr) in list.iter().enumerate() {
        arr.set(Key::Int(idx as i64), addr.to_php_object(vm));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

fn format_adrlist_str(list: &[Rfc822Address]) -> String {
    list.iter()
        .map(Rfc822Address::format_display)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Build the `stdClass` returned by `imap_rfc822_parse_headers` (and base for `imap_headerinfo`).
pub(super) fn parse_headers_to_object(vm: &mut Vm, raw: &str, default_host: &str) -> ZObj {
    let headers = parse_raw_headers(raw);
    let obj = vm.new_stdclass();

    let mut date: Option<String> = None;
    let mut subject: Option<String> = None;
    let mut in_reply_to: Option<String> = None;
    let mut message_id: Option<String> = None;
    let mut newsgroups: Option<String> = None;
    let mut followup_to: Option<String> = None;
    let mut references: Option<String> = None;
    let mut to_raw: Option<String> = None;
    let mut from_raw: Option<String> = None;
    let mut reply_to_raw: Option<String> = None;
    let mut sender_raw: Option<String> = None;
    let mut cc_raw: Option<String> = None;
    let mut bcc_raw: Option<String> = None;
    let mut return_path_raw: Option<String> = None;

    for (name, value) in headers {
        match name.as_str() {
            "date" if date.is_none() => date = Some(value),
            "subject" if subject.is_none() => subject = Some(value),
            "in-reply-to" if in_reply_to.is_none() => in_reply_to = Some(value),
            "message-id" if message_id.is_none() => message_id = Some(value),
            "newsgroups" if newsgroups.is_none() => newsgroups = Some(value),
            "followup-to" if followup_to.is_none() => followup_to = Some(value),
            "references" if references.is_none() => references = Some(value),
            "to" => append_header(&mut to_raw, value),
            "from" => append_header(&mut from_raw, value),
            "reply-to" => append_header(&mut reply_to_raw, value),
            "sender" => append_header(&mut sender_raw, value),
            "cc" => append_header(&mut cc_raw, value),
            "bcc" => append_header(&mut bcc_raw, value),
            "return-path" => append_header(&mut return_path_raw, value),
            _ => {}
        }
    }

    if let Some(ref d) = date {
        set_std_prop(&obj, "date", Zval::Str(ZStr::new(d.as_bytes().to_vec())));
        set_std_prop(&obj, "Date", Zval::Str(ZStr::new(d.as_bytes().to_vec())));
    }
    if let Some(ref s) = subject {
        set_std_prop(&obj, "subject", Zval::Str(ZStr::new(s.as_bytes().to_vec())));
        set_std_prop(&obj, "Subject", Zval::Str(ZStr::new(s.as_bytes().to_vec())));
    }
    if let Some(ref v) = in_reply_to {
        set_std_prop(
            &obj,
            "in_reply_to",
            Zval::Str(ZStr::new(v.as_bytes().to_vec())),
        );
    }
    if let Some(ref v) = message_id {
        set_std_prop(
            &obj,
            "message_id",
            Zval::Str(ZStr::new(v.as_bytes().to_vec())),
        );
    }
    if let Some(ref v) = newsgroups {
        set_std_prop(
            &obj,
            "newsgroups",
            Zval::Str(ZStr::new(v.as_bytes().to_vec())),
        );
    }
    if let Some(ref v) = followup_to {
        set_std_prop(
            &obj,
            "followup_to",
            Zval::Str(ZStr::new(v.as_bytes().to_vec())),
        );
    }
    if let Some(ref v) = references {
        set_std_prop(
            &obj,
            "references",
            Zval::Str(ZStr::new(v.as_bytes().to_vec())),
        );
    }

    // c-client defaults reply_to and sender to `from` when absent.
    let from_list = from_raw.as_deref().map(|s| parse_adrlist(s, default_host));
    let reply_to_list = reply_to_raw
        .as_deref()
        .map(|s| parse_adrlist(s, default_host))
        .or_else(|| from_list.clone());
    let sender_list = sender_raw
        .as_deref()
        .map(|s| parse_adrlist(s, default_host))
        .or_else(|| from_list.clone());

    set_addr_field(
        vm,
        &obj,
        "toaddress",
        "to",
        to_raw.as_deref().map(|s| parse_adrlist(s, default_host)),
    );
    set_addr_field(vm, &obj, "fromaddress", "from", from_list);
    set_addr_field(vm, &obj, "reply_toaddress", "reply_to", reply_to_list);
    set_addr_field(vm, &obj, "senderaddress", "sender", sender_list);
    set_addr_field(
        vm,
        &obj,
        "ccaddress",
        "cc",
        cc_raw.as_deref().map(|s| parse_adrlist(s, default_host)),
    );
    set_addr_field(
        vm,
        &obj,
        "bccaddress",
        "bcc",
        bcc_raw.as_deref().map(|s| parse_adrlist(s, default_host)),
    );
    set_addr_field(
        vm,
        &obj,
        "return_pathaddress",
        "return_path",
        return_path_raw
            .as_deref()
            .map(|s| parse_adrlist(s, default_host)),
    );

    obj
}

fn append_header(slot: &mut Option<String>, val: String) {
    match slot {
        Some(existing) => {
            existing.push_str(", ");
            existing.push_str(&val);
        }
        None => *slot = Some(val),
    }
}

fn set_addr_field(
    vm: &mut Vm,
    obj: &ZObj,
    str_prop: &str,
    arr_prop: &str,
    list: Option<Vec<Rfc822Address>>,
) {
    if let Some(list) = list
        && !list.is_empty()
    {
        let formatted = format_adrlist_str(&list);
        set_std_prop(obj, str_prop, Zval::Str(ZStr::new(formatted.into_bytes())));
        let arr = adrlist_to_zval(vm, &list);
        set_std_prop(obj, arr_prop, arr);
    }
}
