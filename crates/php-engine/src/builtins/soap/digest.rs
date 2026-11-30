//! HTTP Digest authentication used by the SOAP transport.

use std::collections::HashMap;

use crate::builtins::hash::{hex, md5_digest};
use crate::builtins::string::url_parse;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Origin {
    scheme: Vec<u8>,
    host: Vec<u8>,
    port: u16,
}

impl Origin {
    pub(super) fn parse(url: &[u8]) -> Option<Self> {
        let url = url_parse(url)?;
        let scheme = url.scheme?.to_vec();
        let port = url
            .port
            .filter(|&port| port != 0)
            .unwrap_or_else(|| if scheme == b"https" { 443 } else { 80 });
        Some(Self {
            scheme,
            host: url.host?.to_ascii_lowercase(),
            port,
        })
    }
}

#[derive(Clone)]
pub(super) struct Challenge {
    pub(super) origin: Origin,
    fields: HashMap<Vec<u8>, Vec<u8>>,
    count: u64,
}

impl Challenge {
    pub(super) fn parse(origin: Origin, value: &[u8]) -> Option<Self> {
        let mut remaining = value.strip_prefix(b"Digest")?;
        if !remaining.first().is_some_and(u8::is_ascii_whitespace) {
            return None;
        }
        let mut fields = HashMap::new();
        loop {
            remaining = remaining.trim_ascii_start();
            let Some(equal) = remaining.iter().position(|&byte| byte == b'=') else {
                break;
            };
            let name = remaining[..equal].trim_ascii_end();
            if name.is_empty() || name.contains(&b',') {
                break;
            }
            remaining = remaining[equal + 1..].trim_ascii_start();
            let field = if let Some(quoted) = remaining.strip_prefix(b"\"") {
                let end = quoted.iter().position(|&byte| byte == b'"')?;
                remaining = &quoted[end + 1..];
                &quoted[..end]
            } else {
                let end = remaining
                    .iter()
                    .position(|&b| b == b',' || b.is_ascii_whitespace())
                    .unwrap_or(remaining.len());
                let field = &remaining[..end];
                remaining = &remaining[end..];
                field
            };
            fields.insert(name.to_vec(), field.to_vec());
            let Some(comma) = remaining.iter().position(|&byte| byte == b',') else {
                break;
            };
            remaining = &remaining[comma + 1..];
        }
        (fields.contains_key(b"nonce".as_slice())).then_some(Self {
            origin,
            fields,
            count: 0,
        })
    }

    pub(super) fn header(&mut self, url: &[u8], login: &[u8], password: &[u8]) -> Option<Vec<u8>> {
        let url = url_parse(url)?;
        let mut target = url
            .path
            .as_deref()
            .filter(|path| !path.is_empty())
            .unwrap_or(b"/")
            .to_vec();
        if let Some(query) = url.query {
            target.push(b'?');
            target.extend_from_slice(&query);
        }
        let field = |name: &[u8]| self.fields.get(name).map(Vec::as_slice);
        let realm = field(b"realm").unwrap_or_default();
        let nonce = field(b"nonce")?;
        let algorithm = field(b"algorithm");
        let qop = field(b"qop").is_some();
        let mut random = [0; 4];
        getrandom::fill(&mut random).ok()?;
        let cnonce = hex(&random);
        self.count = self.count.saturating_add(1);
        // ext/soap formats nc as decimal, then uses its first eight digits.
        let count = format!("{:08}", self.count);
        let nc = &count.as_bytes()[..8];

        let mut ha1 = digest(&[login, realm, password]);
        if algorithm.is_some_and(|name| name.eq_ignore_ascii_case(b"md5-sess")) {
            ha1 = digest(&[&ha1, nonce, &cnonce]);
        }
        let ha2 = digest(&[b"POST", &target]);
        let response = if qop {
            digest(&[&ha1, nonce, nc, &cnonce, b"auth", &ha2])
        } else {
            digest(&[&ha1, nonce, &ha2])
        };
        if let Some(fragment) = url.fragment {
            target.push(b'#');
            target.extend_from_slice(&fragment);
        }

        let mut line = b"Authorization: Digest username=".to_vec();
        quote(&mut line, login)?;
        if let Some(realm) = field(b"realm") {
            line.extend_from_slice(b", realm=");
            quote(&mut line, realm)?;
        }
        line.extend_from_slice(b", nonce=");
        quote(&mut line, nonce)?;
        line.extend_from_slice(b", uri=");
        quote(&mut line, &target)?;
        if qop {
            line.extend_from_slice(b", qop=auth, nc=");
            line.extend_from_slice(nc);
            line.extend_from_slice(b", cnonce=");
            quote(&mut line, &cnonce)?;
        }
        line.extend_from_slice(b", response=");
        quote(&mut line, &response)?;
        for name in [b"opaque".as_slice(), b"algorithm"] {
            if let Some(value) = field(name) {
                line.extend_from_slice(b", ");
                line.extend_from_slice(name);
                line.push(b'=');
                quote(&mut line, value)?;
            }
        }
        line.extend_from_slice(b"\r\n");
        Some(line)
    }
}

fn digest(parts: &[&[u8]]) -> Vec<u8> {
    hex(&md5_digest(&parts.join(&b':')))
}

fn quote(line: &mut Vec<u8>, value: &[u8]) -> Option<()> {
    line.push(b'"');
    for &byte in value {
        if byte.is_ascii_control() {
            return None;
        }
        if matches!(byte, b'"' | b'\\') {
            line.push(b'\\');
        }
        line.push(byte);
    }
    line.push(b'"');
    Some(())
}
