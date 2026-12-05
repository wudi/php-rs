//! Pure-Rust POP3 (RFC 1939 + STLS) client for `{host/pop3}` connections.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use super::bodystruct::{BodyPart, extract_raw_section, parse_raw_mime, split_header_body};
use super::spec::{MailboxSpec, TlsMode};
use super::transport::Transport;

pub(super) struct Pop3Session {
    transport: Transport,
    pub(super) spec: MailboxSpec,
    pub(super) num_msgs: i64,
    pub(super) total_size: i64,
    pub(super) sizes: HashMap<i64, i64>,
    pub(super) deleted: HashSet<i64>,
    pub(super) raw_cache: HashMap<i64, Vec<u8>>,
    pub(super) header_cache: HashMap<i64, Vec<u8>>,
    pub(super) errors: Vec<String>,
}

impl Pop3Session {
    pub(super) fn connect(
        transport: Transport,
        spec: MailboxSpec,
        user: &str,
        password: &str,
        connect_timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let mut sess = Self {
            transport,
            spec,
            num_msgs: 0,
            total_size: 0,
            sizes: HashMap::new(),
            deleted: HashSet::new(),
            raw_cache: HashMap::new(),
            header_cache: HashMap::new(),
            errors: Vec::new(),
        };

        let greeting = sess.read_status_line()?;
        if !greeting.starts_with("+OK") {
            return Err(format!("Unexpected POP3 greeting: {greeting}"));
        }

        // STLS if required or opportunistic
        if !sess.transport.is_tls
            && matches!(
                sess.spec.tls_mode,
                TlsMode::StartTlsRequired | TlsMode::Opportunistic
            )
        {
            let supports_stls = sess.check_capa_stls();
            if supports_stls {
                sess.send_cmd("STLS")?;
                let resp = sess.read_status_line()?;
                if !resp.starts_with("+OK") {
                    if sess.spec.tls_mode == TlsMode::StartTlsRequired {
                        return Err(format!("POP3 STLS failed: {resp}"));
                    }
                } else {
                    sess.transport.upgrade_tls(connect_timeout)?;
                }
            } else if sess.spec.tls_mode == TlsMode::StartTlsRequired {
                return Err("POP3 server does not advertise STLS".to_owned());
            }
        }

        let effective_user = sess
            .spec
            .user_override
            .clone()
            .unwrap_or_else(|| user.to_owned());
        sess.send_cmd(&format!("USER {effective_user}"))?;
        let r = sess.read_status_line()?;
        if !r.starts_with("+OK") {
            return Err(format!("POP3 USER failed: {r}"));
        }
        sess.send_cmd(&format!("PASS {password}"))?;
        let r = sess.read_status_line()?;
        if !r.starts_with("+OK") {
            return Err(format!("POP3 PASS failed: {r}"));
        }

        sess.refresh_stat()?;
        Ok(sess)
    }

    fn send_cmd(&mut self, cmd: &str) -> Result<(), String> {
        self.transport.write_all(format!("{cmd}\r\n").as_bytes())
    }

    fn read_status_line(&mut self) -> Result<String, String> {
        let line = self.transport.read_line()?;
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    fn read_multiline(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let line = self.transport.read_line()?;
            if line == b"." {
                break;
            }
            if let Some(stripped) = line.strip_prefix(b"..") {
                out.push(b'.');
                out.extend_from_slice(stripped);
            } else {
                out.extend_from_slice(&line);
            }
            out.extend_from_slice(b"\r\n");
        }
        Ok(out)
    }

    fn check_capa_stls(&mut self) -> bool {
        if self.send_cmd("CAPA").is_err() {
            return false;
        }
        let Ok(status) = self.read_status_line() else {
            return false;
        };
        if !status.starts_with("+OK") {
            return false;
        }
        let Ok(body) = self.read_multiline() else {
            return false;
        };
        let text = String::from_utf8_lossy(&body);
        text.lines().any(|l| l.trim().eq_ignore_ascii_case("STLS"))
    }

    pub(super) fn refresh_stat(&mut self) -> Result<(), String> {
        self.send_cmd("STAT")?;
        let line = self.read_status_line()?;
        if !line.starts_with("+OK") {
            return Err(format!("POP3 STAT failed: {line}"));
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        self.num_msgs = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        self.total_size = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);

        self.sizes.clear();
        self.send_cmd("LIST")?;
        let lstat = self.read_status_line()?;
        if lstat.starts_with("+OK") {
            let body = self.read_multiline()?;
            for row in String::from_utf8_lossy(&body).lines() {
                let cols: Vec<&str> = row.split_whitespace().collect();
                if let (Some(n), Some(sz)) = (
                    cols.first().and_then(|s| s.parse::<i64>().ok()),
                    cols.get(1).and_then(|s| s.parse::<i64>().ok()),
                ) {
                    self.sizes.insert(n, sz);
                }
            }
        }
        Ok(())
    }

    pub(super) fn ping(&mut self) -> bool {
        if !self.transport.is_alive() {
            return false;
        }
        if self.send_cmd("NOOP").is_err() {
            return false;
        }
        matches!(self.read_status_line(), Ok(s) if s.starts_with("+OK"))
    }

    pub(super) fn fetch_raw(&mut self, msgno: i64) -> Result<Vec<u8>, String> {
        if let Some(cached) = self.raw_cache.get(&msgno) {
            return Ok(cached.clone());
        }
        self.send_cmd(&format!("RETR {msgno}"))?;
        let status = self.read_status_line()?;
        if !status.starts_with("+OK") {
            self.errors.push(status.clone());
            return Err(status);
        }
        let data = self.read_multiline()?;
        self.raw_cache.insert(msgno, data.clone());
        Ok(data)
    }

    pub(super) fn fetch_header(&mut self, msgno: i64) -> Result<Vec<u8>, String> {
        if let Some(cached) = self.header_cache.get(&msgno) {
            return Ok(cached.clone());
        }
        if let Some(raw) = self.raw_cache.get(&msgno) {
            let (hdr, _) = split_header_body(raw);
            let h = hdr.to_vec();
            self.header_cache.insert(msgno, h.clone());
            return Ok(h);
        }
        // Try TOP <msgno> 0 first, fallback to RETR
        self.send_cmd(&format!("TOP {msgno} 0"))?;
        let status = self.read_status_line()?;
        if status.starts_with("+OK") {
            let data = self.read_multiline()?;
            self.header_cache.insert(msgno, data.clone());
            return Ok(data);
        }
        let raw = self.fetch_raw(msgno)?;
        let (hdr, _) = split_header_body(&raw);
        let h = hdr.to_vec();
        self.header_cache.insert(msgno, h.clone());
        Ok(h)
    }

    pub(super) fn fetch_body_part(
        &mut self,
        msgno: i64,
        section: &str,
        mime_only: bool,
    ) -> Result<Vec<u8>, String> {
        let raw = self.fetch_raw(msgno)?;
        extract_raw_section(&raw, section, mime_only)
            .ok_or_else(|| format!("Section {section} not found"))
    }

    pub(super) fn fetch_structure(&mut self, msgno: i64) -> Result<BodyPart, String> {
        let raw = self.fetch_raw(msgno)?;
        let (part, _) = parse_raw_mime(&raw);
        Ok(part)
    }

    pub(super) fn mark_deleted(&mut self, msgno: i64) {
        self.deleted.insert(msgno);
    }

    pub(super) fn unmark_deleted(&mut self, msgno: i64) {
        self.deleted.remove(&msgno);
    }

    pub(super) fn expunge(&mut self) -> Result<(), String> {
        let to_del: Vec<i64> = self.deleted.iter().copied().collect();
        for n in to_del {
            self.send_cmd(&format!("DELE {n}"))?;
            let r = self.read_status_line()?;
            if !r.starts_with("+OK") {
                self.errors.push(r);
            }
        }
        self.deleted.clear();
        Ok(())
    }

    pub(super) fn close(&mut self, expunge: bool) {
        if expunge {
            let _ = self.expunge();
        } else if !self.deleted.is_empty() {
            let _ = self.send_cmd("RSET");
            let _ = self.read_status_line();
        }
        let _ = self.send_cmd("QUIT");
        let _ = self.read_status_line();
        self.transport.close();
    }

    pub(super) fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }
}
