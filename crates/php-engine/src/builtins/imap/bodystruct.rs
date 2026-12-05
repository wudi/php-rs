//! MIME & IMAP `BODYSTRUCTURE` representation and PHP `stdClass` conversion.

use crate::array::{ArrayHandle, Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::constants::*;
use super::imap_proto::SExpr;
use super::rfc822::parse_raw_headers;
use super::set_std_prop;

#[derive(Debug, Clone, Default)]
pub(super) struct BodyPart {
    pub primary_type: i64,
    pub encoding: i64,
    pub subtype: Option<String>,
    pub description: Option<String>,
    pub id: Option<String>,
    pub lines: Option<i64>,
    pub bytes: Option<i64>,
    pub disposition: Option<String>,
    pub dparameters: Vec<(String, String)>,
    pub parameters: Vec<(String, String)>,
    pub parts: Vec<BodyPart>,
}

impl BodyPart {
    /// Convert to the exact `stdClass` structure returned by `imap_fetchstructure` / `imap_bodystruct`.
    pub(super) fn to_php_object(&self, vm: &mut Vm) -> Zval {
        let obj = vm.new_stdclass();
        set_std_prop(&obj, "type", Zval::Long(self.primary_type));
        set_std_prop(&obj, "encoding", Zval::Long(self.encoding));

        if let Some(ref st) = self.subtype {
            set_std_prop(&obj, "ifsubtype", Zval::Long(1));
            set_std_prop(
                &obj,
                "subtype",
                Zval::Str(ZStr::new(st.as_bytes().to_vec())),
            );
        } else {
            set_std_prop(&obj, "ifsubtype", Zval::Long(0));
        }

        if let Some(ref desc) = self.description {
            set_std_prop(&obj, "ifdescription", Zval::Long(1));
            set_std_prop(
                &obj,
                "description",
                Zval::Str(ZStr::new(desc.as_bytes().to_vec())),
            );
        } else {
            set_std_prop(&obj, "ifdescription", Zval::Long(0));
        }

        if let Some(ref id) = self.id {
            set_std_prop(&obj, "ifid", Zval::Long(1));
            set_std_prop(&obj, "id", Zval::Str(ZStr::new(id.as_bytes().to_vec())));
        } else {
            set_std_prop(&obj, "ifid", Zval::Long(0));
        }

        if let Some(lines) = self.lines {
            set_std_prop(&obj, "lines", Zval::Long(lines));
        }
        if let Some(bytes) = self.bytes {
            set_std_prop(&obj, "bytes", Zval::Long(bytes));
        }

        if let Some(ref disp) = self.disposition {
            set_std_prop(&obj, "ifdisposition", Zval::Long(1));
            set_std_prop(
                &obj,
                "disposition",
                Zval::Str(ZStr::new(disp.as_bytes().to_vec())),
            );
        } else {
            set_std_prop(&obj, "ifdisposition", Zval::Long(0));
        }

        if !self.dparameters.is_empty() {
            set_std_prop(&obj, "ifdparameters", Zval::Long(1));
            let arr = params_to_php_array(vm, &self.dparameters);
            set_std_prop(&obj, "dparameters", arr);
        } else {
            set_std_prop(&obj, "ifdparameters", Zval::Long(0));
        }

        if !self.parameters.is_empty() {
            set_std_prop(&obj, "ifparameters", Zval::Long(1));
            let arr = params_to_php_array(vm, &self.parameters);
            set_std_prop(&obj, "parameters", arr);
        } else {
            set_std_prop(&obj, "ifparameters", Zval::Long(0));
        }

        if !self.parts.is_empty() {
            let mut parts_arr = ZArray::with_capacity(self.parts.len());
            for (idx, part) in self.parts.iter().enumerate() {
                parts_arr.set(Key::Int(idx as i64), part.to_php_object(vm));
            }
            set_std_prop(&obj, "parts", Zval::Arr(ArrayHandle::new(parts_arr)));
        }

        Zval::Obj(obj)
    }

    /// Locate a sub-part by IMAP section string (e.g. `"1"`, `"1.2"`, `"2"`).
    pub(super) fn find_section(&self, section: &str) -> Option<&BodyPart> {
        if section.is_empty() || section == "0" {
            return Some(self);
        }
        let mut current = self;
        for seg in section.split('.') {
            let idx: usize = seg.parse().ok()?;
            if idx == 0 {
                return None;
            }
            if current.parts.is_empty() {
                // Single-part message: section "1" refers to the message itself.
                if idx == 1 && section == "1" {
                    return Some(current);
                }
                return None;
            }
            current = current.parts.get(idx - 1)?;
        }
        Some(current)
    }
}

fn params_to_php_array(vm: &mut Vm, params: &[(String, String)]) -> Zval {
    let mut arr = ZArray::with_capacity(params.len());
    for (idx, (k, v)) in params.iter().enumerate() {
        let p = vm.new_stdclass();
        set_std_prop(&p, "attribute", Zval::Str(ZStr::new(k.as_bytes().to_vec())));
        set_std_prop(&p, "value", Zval::Str(ZStr::new(v.as_bytes().to_vec())));
        arr.set(Key::Int(idx as i64), Zval::Obj(p));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

pub(super) fn primary_type_from_str(s: &str) -> i64 {
    match s.to_ascii_uppercase().as_str() {
        "TEXT" => TYPETEXT,
        "MULTIPART" => TYPEMULTIPART,
        "MESSAGE" => TYPEMESSAGE,
        "APPLICATION" => TYPEAPPLICATION,
        "AUDIO" => TYPEAUDIO,
        "IMAGE" => TYPEIMAGE,
        "VIDEO" => TYPEVIDEO,
        "MODEL" => TYPEMODEL,
        _ => TYPEOTHER,
    }
}

pub(super) fn encoding_from_str(s: &str) -> i64 {
    match s.to_ascii_uppercase().as_str() {
        "7BIT" => ENC7BIT,
        "8BIT" => ENC8BIT,
        "BINARY" => ENCBINARY,
        "BASE64" => ENCBASE64,
        "QUOTED-PRINTABLE" => ENCQUOTEDPRINTABLE,
        _ => ENCOTHER,
    }
}

fn parse_sexpr_params(expr: &SExpr) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let SExpr::List(items) = expr {
        let mut iter = items.iter();
        while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
            if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                out.push((ks.to_owned(), vs.to_owned()));
            }
        }
    }
    out
}

fn parse_sexpr_disposition(expr: &SExpr) -> (Option<String>, Vec<(String, String)>) {
    if let SExpr::List(items) = expr
        && let Some(disp) = items.first().and_then(SExpr::as_str)
    {
        let params = items.get(1).map(parse_sexpr_params).unwrap_or_default();
        return (Some(disp.to_ascii_uppercase()), params);
    }
    (None, Vec::new())
}

/// Parse an IMAP RFC 3501 `BODYSTRUCTURE` S-expression into a [`BodyPart`].
pub(super) fn parse_bodystructure(expr: &SExpr) -> Option<BodyPart> {
    let SExpr::List(items) = expr else {
        return None;
    };
    if items.is_empty() {
        return None;
    }

    // Multipart body starts with one or more nested body lists, followed by subtype string.
    if matches!(items[0], SExpr::List(_)) {
        let mut parts = Vec::new();
        let mut idx = 0;
        while idx < items.len() && matches!(items[idx], SExpr::List(_)) {
            if let Some(sub) = parse_bodystructure(&items[idx]) {
                parts.push(sub);
            }
            idx += 1;
        }
        let subtype = items
            .get(idx)
            .and_then(SExpr::as_str)
            .map(str::to_ascii_uppercase);
        let parameters = items
            .get(idx + 1)
            .map(parse_sexpr_params)
            .unwrap_or_default();
        let (disposition, dparameters) = items
            .get(idx + 2)
            .map(parse_sexpr_disposition)
            .unwrap_or((None, Vec::new()));

        return Some(BodyPart {
            primary_type: TYPEMULTIPART,
            encoding: ENC7BIT,
            subtype,
            description: None,
            id: None,
            lines: None,
            bytes: None,
            disposition,
            dparameters,
            parameters,
            parts,
        });
    }

    // Single-part body:
    // (type subtype params id description encoding size [lines | envelope body lines] [md5 disposition ...])
    let primary_str = items.first().and_then(SExpr::as_str)?;
    let primary_type = primary_type_from_str(primary_str);
    let subtype = items
        .get(1)
        .and_then(SExpr::as_str)
        .map(str::to_ascii_uppercase);
    let parameters = items.get(2).map(parse_sexpr_params).unwrap_or_default();
    let id = items.get(3).and_then(SExpr::as_str).map(str::to_owned);
    let description = items.get(4).and_then(SExpr::as_str).map(str::to_owned);
    let encoding = items
        .get(5)
        .and_then(SExpr::as_str)
        .map(encoding_from_str)
        .unwrap_or(ENC7BIT);
    let bytes = items.get(6).and_then(SExpr::as_i64);

    let mut lines = None;
    let mut nested_parts = Vec::new();
    let ext_idx = if primary_type == TYPETEXT {
        lines = items.get(7).and_then(SExpr::as_i64);
        8
    } else if primary_type == TYPEMESSAGE && subtype.as_deref().is_some_and(|s| s == "RFC822") {
        // (envelope bodystructure lines)
        if let Some(sub) = items.get(8).and_then(parse_bodystructure) {
            nested_parts.push(sub);
        }
        lines = items.get(9).and_then(SExpr::as_i64);
        10
    } else {
        7
    };

    // Extension data: [md5, disposition, language, location]
    let (disposition, dparameters) = items
        .get(ext_idx + 1)
        .map(parse_sexpr_disposition)
        .unwrap_or((None, Vec::new()));

    Some(BodyPart {
        primary_type,
        encoding,
        subtype,
        description,
        id,
        lines,
        bytes,
        disposition,
        dparameters,
        parameters,
        parts: nested_parts,
    })
}

/// Offline MIME structure parser (used for POP3 messages).
pub(super) fn parse_raw_mime(raw: &[u8]) -> (BodyPart, Vec<u8>) {
    let (header_bytes, body_bytes) = split_header_body(raw);
    let header_str = String::from_utf8_lossy(header_bytes);
    let headers = parse_raw_headers(&header_str);

    let mut content_type = "text/plain".to_owned();
    let mut ct_params = Vec::new();
    let mut encoding = ENC7BIT;
    let mut description = None;
    let mut id = None;
    let mut disposition = None;
    let mut dparameters = Vec::new();

    for (k, v) in headers {
        match k.as_str() {
            "content-type" => {
                let (ct, params) = parse_header_value_params(&v);
                if !ct.is_empty() {
                    content_type = ct;
                }
                ct_params = params;
            }
            "content-transfer-encoding" => {
                encoding = encoding_from_str(v.trim());
            }
            "content-description" => description = Some(v),
            "content-id" => id = Some(v),
            "content-disposition" => {
                let (d, dp) = parse_header_value_params(&v);
                if !d.is_empty() {
                    disposition = Some(d.to_ascii_uppercase());
                }
                dparameters = dp;
            }
            _ => {}
        }
    }

    let (prim_s, sub_s) = match content_type.split_once('/') {
        Some((p, s)) => (p.trim(), s.trim()),
        None => (content_type.trim(), "PLAIN"),
    };
    let primary_type = primary_type_from_str(prim_s);
    let subtype = Some(sub_s.to_ascii_uppercase());

    if primary_type == TYPEMULTIPART {
        let boundary = ct_params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("boundary"))
            .map(|(_, v)| v.clone());
        let mut parts = Vec::new();
        if let Some(ref b) = boundary {
            for chunk in split_multipart(body_bytes, b.as_bytes()) {
                let (sub_part, _) = parse_raw_mime(chunk);
                parts.push(sub_part);
            }
        }
        return (
            BodyPart {
                primary_type,
                encoding: ENC7BIT,
                subtype,
                description,
                id,
                lines: None,
                bytes: Some(body_bytes.len() as i64),
                disposition,
                dparameters,
                parameters: ct_params,
                parts,
            },
            body_bytes.to_vec(),
        );
    }

    let lines = body_bytes.iter().filter(|&&b| b == b'\n').count() as i64;
    (
        BodyPart {
            primary_type,
            encoding,
            subtype,
            description,
            id,
            lines: Some(lines),
            bytes: Some(body_bytes.len() as i64),
            disposition,
            dparameters,
            parameters: ct_params,
            parts: Vec::new(),
        },
        body_bytes.to_vec(),
    )
}

/// Extract raw section content from a full RFC 2822 message (used for POP3 `imap_fetchbody`/`imap_fetchmime`).
pub(super) fn extract_raw_section(
    raw: &[u8],
    section: &str,
    mime_header_only: bool,
) -> Option<Vec<u8>> {
    if section.is_empty() {
        let (hdr, body) = split_header_body(raw);
        return Some(if mime_header_only {
            hdr.to_vec()
        } else {
            body.to_vec()
        });
    }
    let mut current = raw;
    let segments: Vec<&str> = section.split('.').collect();
    for (depth, seg) in segments.iter().enumerate() {
        let idx: usize = seg.parse().ok()?;
        if idx == 0 {
            return None;
        }
        let (hdr_bytes, body_bytes) = split_header_body(current);
        let hdr_str = String::from_utf8_lossy(hdr_bytes);
        let headers = parse_raw_headers(&hdr_str);
        let boundary = headers.iter().find_map(|(k, v)| {
            if k == "content-type" {
                let (ct, params) = parse_header_value_params(v);
                if ct.to_ascii_lowercase().starts_with("multipart/") {
                    return params
                        .into_iter()
                        .find(|(pk, _)| pk.eq_ignore_ascii_case("boundary"))
                        .map(|(_, pv)| pv);
                }
            }
            None
        });

        if let Some(b) = boundary {
            let parts = split_multipart(body_bytes, b.as_bytes());
            current = *parts.get(idx - 1)?;
        } else if idx == 1 && depth == segments.len() - 1 {
            return Some(if mime_header_only {
                hdr_bytes.to_vec()
            } else {
                body_bytes.to_vec()
            });
        } else {
            return None;
        }
    }
    let (hdr, body) = split_header_body(current);
    Some(if mime_header_only {
        hdr.to_vec()
    } else {
        body.to_vec()
    })
}

pub(super) fn split_header_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        (&raw[..pos + 2], &raw[pos + 4..])
    } else if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        (&raw[..pos + 1], &raw[pos + 2..])
    } else {
        (raw, &[])
    }
}

fn parse_header_value_params(val: &str) -> (String, Vec<(String, String)>) {
    let mut parts = val.split(';');
    let main = parts.next().unwrap_or("").trim().to_owned();
    let mut params = Vec::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_owned();
            let v = v.trim();
            let unquoted = if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
                v[1..v.len() - 1].to_owned()
            } else {
                v.to_owned()
            };
            params.push((key, unquoted));
        }
    }
    (main, params)
}

fn split_multipart<'a>(body: &'a [u8], boundary: &[u8]) -> Vec<&'a [u8]> {
    let mut marker = Vec::with_capacity(boundary.len() + 2);
    marker.extend_from_slice(b"--");
    marker.extend_from_slice(boundary);

    let mut positions = Vec::new();
    let mut i = 0;
    while i + marker.len() <= body.len() {
        if &body[i..i + marker.len()] == marker.as_slice() {
            positions.push(i);
            i += marker.len();
        } else {
            i += 1;
        }
    }

    let mut parts = Vec::new();
    for w in positions.windows(2) {
        let mut start = w[0] + marker.len();
        if body[start..].starts_with(b"--") {
            break;
        }
        if body[start..].starts_with(b"\r\n") {
            start += 2;
        } else if body[start..].starts_with(b"\n") {
            start += 1;
        }
        let mut end = w[1];
        if end >= 2 && &body[end - 2..end] == b"\r\n" {
            end -= 2;
        } else if end >= 1 && body[end - 1] == b'\n' {
            end -= 1;
        }
        if start <= end {
            parts.push(&body[start..end]);
        }
    }
    parts
}
