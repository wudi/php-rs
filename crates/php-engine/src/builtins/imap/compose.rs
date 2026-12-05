//! `imap_mail_compose($envelope, $bodies)` implementation matching PHP `ext-imap`.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::array::{ArrayHandle, Key};
use crate::zval::Zval;

use super::constants::*;

static BOUNDARY_SEQ: AtomicU64 = AtomicU64::new(1);

fn primary_type_name(ty: i64) -> &'static str {
    match ty {
        TYPETEXT => "TEXT",
        TYPEMULTIPART => "MULTIPART",
        TYPEMESSAGE => "MESSAGE",
        TYPEAPPLICATION => "APPLICATION",
        TYPEAUDIO => "AUDIO",
        TYPEIMAGE => "IMAGE",
        TYPEVIDEO => "VIDEO",
        TYPEMODEL => "MODEL",
        _ => "X-UNKNOWN",
    }
}

fn encoding_name(enc: i64) -> &'static str {
    match enc {
        ENC7BIT => "7BIT",
        ENC8BIT => "8BIT",
        ENCBINARY => "BINARY",
        ENCBASE64 => "BASE64",
        ENCQUOTEDPRINTABLE => "QUOTED-PRINTABLE",
        _ => "X-UNKNOWN",
    }
}

fn get_str_field(arr: &ArrayHandle, key: &[u8]) -> Option<Vec<u8>> {
    let val = arr.get(&Key::Str(crate::zval::ZStr::new(key.to_vec())))?;
    match &*val {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        Zval::Long(n) => Some(n.to_string().into_bytes()),
        _ => None,
    }
}

fn get_int_field(arr: &ArrayHandle, key: &[u8]) -> Option<i64> {
    let val = arr.get(&Key::Str(crate::zval::ZStr::new(key.to_vec())))?;
    match &*val {
        Zval::Long(n) => Some(*n),
        Zval::Str(s) => std::str::from_utf8(s.as_bytes()).ok()?.parse().ok(),
        _ => None,
    }
}

fn get_arr_field(arr: &ArrayHandle, key: &[u8]) -> Option<ArrayHandle> {
    let val = arr.get(&Key::Str(crate::zval::ZStr::new(key.to_vec())))?;
    match &*val {
        Zval::Arr(a) => Some(a.clone()),
        _ => None,
    }
}

fn append_params(out: &mut Vec<u8>, params: &ArrayHandle) {
    for (k, v) in params.iter() {
        let key_bytes = match &*k {
            Key::Str(s) => s.as_bytes().to_vec(),
            Key::Int(n) => n.to_string().into_bytes(),
        };
        let val_bytes = match &*v {
            Zval::Str(s) => s.as_bytes().to_vec(),
            Zval::Long(n) => n.to_string().into_bytes(),
            _ => continue,
        };
        out.extend_from_slice(b"; ");
        out.extend_from_slice(&key_bytes);
        out.extend_from_slice(b"=\"");
        for &b in &val_bytes {
            if b == b'"' || b == b'\\' {
                out.push(b'\\');
            }
            out.push(b);
        }
        out.push(b'"');
    }
}

fn write_part_headers(out: &mut Vec<u8>, part: &ArrayHandle, boundary: Option<&str>) {
    let ty = get_int_field(part, b"type").unwrap_or(TYPETEXT);
    let subtype = get_str_field(part, b"subtype").unwrap_or_else(|| {
        if ty == TYPEMULTIPART {
            b"MIXED".to_vec()
        } else {
            b"PLAIN".to_vec()
        }
    });
    let encoding = get_int_field(part, b"encoding").unwrap_or(ENC7BIT);

    out.extend_from_slice(b"Content-Type: ");
    out.extend_from_slice(primary_type_name(ty).as_bytes());
    out.push(b'/');
    out.extend_from_slice(&subtype);
    if let Some(charset) = get_str_field(part, b"charset") {
        out.extend_from_slice(b"; CHARSET=");
        out.extend_from_slice(&charset);
    }
    if let Some(params) = get_arr_field(part, b"type.parameters") {
        append_params(out, &params);
    }
    if let Some(b) = boundary {
        out.extend_from_slice(b"; BOUNDARY=\"");
        out.extend_from_slice(b.as_bytes());
        out.push(b'"');
    }
    out.extend_from_slice(b"\r\n");

    if ty != TYPEMULTIPART {
        out.extend_from_slice(b"Content-Transfer-Encoding: ");
        out.extend_from_slice(encoding_name(encoding).as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    if let Some(id) = get_str_field(part, b"id") {
        out.extend_from_slice(b"Content-ID: ");
        out.extend_from_slice(&id);
        out.extend_from_slice(b"\r\n");
    }
    if let Some(desc) = get_str_field(part, b"description") {
        out.extend_from_slice(b"Content-Description: ");
        out.extend_from_slice(&desc);
        out.extend_from_slice(b"\r\n");
    }
    if let Some(disp) = get_str_field(part, b"disposition.type") {
        out.extend_from_slice(b"Content-Disposition: ");
        out.extend_from_slice(&disp);
        if let Some(dparams) = get_arr_field(part, b"disposition") {
            append_params(out, &dparams);
        }
        out.extend_from_slice(b"\r\n");
    }
    if let Some(md5) = get_str_field(part, b"md5") {
        out.extend_from_slice(b"Content-MD5: ");
        out.extend_from_slice(&md5);
        out.extend_from_slice(b"\r\n");
    }
}

/// Compose an RFC 2822 + MIME message from `$envelope` and `$bodies`.
/// Note: matching PHP `ext-imap`, `contents.data` is emitted verbatim (callers pre-encode if needed).
pub(super) fn compose_mail(
    envelope: &ArrayHandle,
    bodies: &ArrayHandle,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();

    // Standard envelope headers in PHP ext-imap order
    let header_map: &[(&[u8], &[u8])] = &[
        (b"remail", b"Remail: "),
        (b"return_path", b"Return-Path: "),
        (b"date", b"Date: "),
        (b"from", b"From: "),
        (b"reply_to", b"Reply-To: "),
        (b"in_reply_to", b"In-Reply-To: "),
        (b"subject", b"Subject: "),
        (b"to", b"To: "),
        (b"cc", b"Cc: "),
        (b"bcc", b"Bcc: "),
        (b"message_id", b"Message-ID: "),
    ];
    for &(key, label) in header_map {
        if let Some(val) = get_str_field(envelope, key) {
            out.extend_from_slice(label);
            out.extend_from_slice(&val);
            out.extend_from_slice(b"\r\n");
        }
    }
    if let Some(custom) = get_arr_field(envelope, b"custom_headers") {
        for (_, v) in custom.iter() {
            if let Zval::Str(s) = &*v {
                out.extend_from_slice(s.as_bytes());
                if !s.as_bytes().ends_with(b"\r\n") {
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
    }

    // Collect body part arrays
    let mut parts: Vec<ArrayHandle> = Vec::new();
    for (_, v) in bodies.iter() {
        if let Zval::Arr(part) = &*v {
            parts.push(part.clone());
        } else {
            return Err("Body part must be an array".to_owned());
        }
    }
    if parts.is_empty() {
        out.extend_from_slice(b"\r\n");
        return Ok(out);
    }

    out.extend_from_slice(b"MIME-Version: 1.0\r\n");

    let first_type = get_int_field(&parts[0], b"type").unwrap_or(TYPETEXT);
    if first_type == TYPEMULTIPART {
        let seq = BOUNDARY_SEQ.fetch_add(1, Ordering::Relaxed);
        let boundary = format!("----=_Part_{seq}_php_rs_imap");
        write_part_headers(&mut out, &parts[0], Some(&boundary));
        out.extend_from_slice(b"\r\n");
        for part in parts.iter().skip(1) {
            out.extend_from_slice(b"--");
            out.extend_from_slice(boundary.as_bytes());
            out.extend_from_slice(b"\r\n");
            write_part_headers(&mut out, part, None);
            out.extend_from_slice(b"\r\n");
            if let Some(data) = get_str_field(part, b"contents.data") {
                out.extend_from_slice(&data);
                if !out.ends_with(b"\r\n") {
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"--\r\n");
    } else {
        let part = &parts[0];
        write_part_headers(&mut out, part, None);
        out.extend_from_slice(b"\r\n");
        if let Some(data) = get_str_field(part, b"contents.data") {
            out.extend_from_slice(&data);
        }
    }

    Ok(out)
}
