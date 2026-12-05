//! Pure-Rust IMAP4rev1 (RFC 3501 + RFC 2087 QUOTA + RFC 4314 ACL + RFC 5256 SORT/THREAD) client.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};

use super::bodystruct::{BodyPart, parse_bodystructure};
use super::constants::*;
use super::spec::{MailboxSpec, TlsMode};
use super::transport::Transport;

#[derive(Debug, Clone)]
pub(super) enum SExpr {
    Atom(String),
    Str(Vec<u8>),
    Nil,
    List(Vec<SExpr>),
}

impl SExpr {
    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            SExpr::Atom(s) => Some(s.as_str()),
            SExpr::Str(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    pub(super) fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            SExpr::Atom(s) => Some(s.as_bytes()),
            SExpr::Str(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub(super) fn as_i64(&self) -> Option<i64> {
        self.as_str()?.parse::<i64>().ok()
    }
}

/// A parsed IMAP line consisting of text segments interleaved with raw `{N}` literals.
#[derive(Debug, Clone)]
pub(super) struct RawImapLine {
    pub tokens: Vec<SExpr>,
    pub raw_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusKind {
    Ok,
    No,
    Bad,
}

#[derive(Debug, Clone)]
pub(super) struct CommandResponse {
    pub status: StatusKind,
    pub text: String,
    pub untagged: Vec<RawImapLine>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ListEntry {
    pub name: String,
    pub delimiter: String,
    pub attributes: i64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct StatusInfo {
    pub flags: i64,
    pub messages: i64,
    pub recent: i64,
    pub unseen: i64,
    pub uidnext: i64,
    pub uidvalidity: i64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct FetchItem {
    pub msgno: i64,
    pub uid: Option<i64>,
    pub flags: Vec<String>,
    pub internaldate: Option<String>,
    pub size: Option<i64>,
    pub envelope: Option<SExpr>,
    pub bodystructure: Option<BodyPart>,
    pub bodies: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct QuotaResource {
    pub usage: i64,
    pub limit: i64,
}

pub(super) struct ImapSession {
    transport: Transport,
    tag_counter: u64,
    pub(super) spec: MailboxSpec,
    pub(super) capabilities: Vec<String>,
    pub(super) selected_mailbox: Option<String>,
    pub(super) readonly: bool,
    pub(super) exists: i64,
    pub(super) recent: i64,
    pub(super) uidvalidity: i64,
    pub(super) uidnext: i64,
    pub(super) alerts: Vec<String>,
    pub(super) errors: Vec<String>,
    /// Cache msgno -> uid (cleared on mailbox switch / expunge / imap_gc)
    pub(super) uid_cache: HashMap<i64, i64>,
}

impl ImapSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn connect(
        transport: Transport,
        spec: MailboxSpec,
        user: &str,
        password: &str,
        flags: i64,
        disabled_auths: &[String],
        connect_timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let mut sess = Self {
            transport,
            tag_counter: 0,
            spec,
            capabilities: Vec::new(),
            selected_mailbox: None,
            readonly: false,
            exists: 0,
            recent: 0,
            uidvalidity: 0,
            uidnext: 0,
            alerts: Vec::new(),
            errors: Vec::new(),
            uid_cache: HashMap::new(),
        };

        // 1. Read server greeting
        let greeting = sess.read_imap_line()?;
        let g_upper = greeting.raw_text.to_ascii_uppercase();
        if !g_upper.starts_with("* OK") && !g_upper.starts_with("* PREAUTH") {
            return Err(format!("Unexpected IMAP greeting: {}", greeting.raw_text));
        }
        let preauth = g_upper.starts_with("* PREAUTH");
        sess.extract_capability_from_line(&greeting.raw_text);
        sess.check_alert_in_line(&greeting.raw_text);

        // 2. Fetch capabilities if not present in greeting
        if sess.capabilities.is_empty() {
            let _ = sess.refresh_capabilities();
        }

        // 3. Handle STARTTLS if needed
        if !sess.transport.is_tls {
            let server_has_starttls = sess.has_capability("STARTTLS");
            match sess.spec.tls_mode {
                TlsMode::StartTlsRequired => {
                    if !server_has_starttls {
                        return Err("Server does not advertise STARTTLS".to_owned());
                    }
                    sess.do_starttls(connect_timeout)?;
                }
                TlsMode::Opportunistic => {
                    if server_has_starttls {
                        sess.do_starttls(connect_timeout)?;
                    }
                }
                TlsMode::Plain | TlsMode::Implicit => {}
            }
        }

        // 4. Authenticate unless PREAUTH
        if !preauth {
            let effective_user = sess
                .spec
                .user_override
                .clone()
                .unwrap_or_else(|| user.to_owned());
            let anonymous = (flags & OP_ANONYMOUS) != 0 || sess.spec.anonymous;
            let secure = (flags & OP_SECURE) != 0 || sess.spec.secure;
            sess.authenticate(&effective_user, password, anonymous, secure, disabled_auths)?;
            // Refresh capabilities after login (RFC 3501)
            let _ = sess.refresh_capabilities();
        }

        // 5. Select mailbox unless OP_HALFOPEN
        if (flags & OP_HALFOPEN) == 0 && !sess.spec.mailbox.is_empty() {
            let ro = (flags & OP_READONLY) != 0 || sess.spec.readonly;
            let mbox = sess.spec.mailbox.clone();
            sess.select_mailbox(&mbox, ro)?;
        }

        Ok(sess)
    }

    pub(super) fn take_alerts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.alerts)
    }

    pub(super) fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    pub(super) fn has_capability(&self, cap: &str) -> bool {
        self.capabilities
            .iter()
            .any(|c| c.eq_ignore_ascii_case(cap))
    }

    fn do_starttls(&mut self, timeout: Option<Duration>) -> Result<(), String> {
        let resp = self.command("STARTTLS")?;
        if resp.status != StatusKind::Ok {
            return Err(format!("STARTTLS failed: {}", resp.text));
        }
        self.transport.upgrade_tls(timeout)?;
        self.capabilities.clear();
        let _ = self.refresh_capabilities();
        Ok(())
    }

    fn refresh_capabilities(&mut self) -> Result<(), String> {
        let resp = self.command("CAPABILITY")?;
        for line in &resp.untagged {
            self.extract_capability_from_line(&line.raw_text);
        }
        Ok(())
    }

    fn extract_capability_from_line(&mut self, raw: &str) {
        let upper = raw.to_ascii_uppercase();
        if let Some(pos) = upper.find("[CAPABILITY ")
            && let Some(end) = raw[pos..].find(']')
        {
            let caps = &raw[pos + 12..pos + end];
            self.capabilities = caps.split_whitespace().map(str::to_owned).collect();
            return;
        }
        if let Some(rest) = raw
            .strip_prefix("* ")
            .and_then(|s| strip_prefix_ci(s, "CAPABILITY "))
        {
            self.capabilities = rest.split_whitespace().map(str::to_owned).collect();
        }
    }

    fn check_alert_in_line(&mut self, raw: &str) {
        let upper = raw.to_ascii_uppercase();
        if let Some(pos) = upper.find("[ALERT]") {
            let msg = raw[pos + 7..].trim();
            if !msg.is_empty() {
                self.alerts.push(msg.to_owned());
            }
        }
    }

    fn is_auth_disabled(disabled: &[String], mech: &str) -> bool {
        disabled.iter().any(|d| d.eq_ignore_ascii_case(mech))
    }

    fn authenticate(
        &mut self,
        user: &str,
        password: &str,
        anonymous: bool,
        secure: bool,
        disabled: &[String],
    ) -> Result<(), String> {
        if anonymous
            && self.has_capability("AUTH=ANONYMOUS")
            && !Self::is_auth_disabled(disabled, "ANONYMOUS")
        {
            let tag = self.next_tag();
            self.transport
                .write_all(format!("{tag} AUTHENTICATE ANONYMOUS\r\n").as_bytes())?;
            let line = self.read_imap_line()?;
            if line.raw_text.starts_with('+') {
                let b64 = STANDARD.encode(user.as_bytes());
                self.transport.write_all(format!("{b64}\r\n").as_bytes())?;
                let resp = self.read_tagged_response(&tag)?;
                if resp.status == StatusKind::Ok {
                    return Ok(());
                }
                return Err(format!("ANONYMOUS authentication failed: {}", resp.text));
            }
        }

        // Try CRAM-MD5 when available and not disabled
        if self.has_capability("AUTH=CRAM-MD5") && !Self::is_auth_disabled(disabled, "CRAM-MD5") {
            let tag = self.next_tag();
            self.transport
                .write_all(format!("{tag} AUTHENTICATE CRAM-MD5\r\n").as_bytes())?;
            let line = self.read_imap_line()?;
            if let Some(chal_b64) = line.raw_text.strip_prefix("+ ")
                && let Ok(challenge) = STANDARD.decode(chal_b64.trim())
            {
                let digest = hmac_md5_hex(password.as_bytes(), &challenge);
                let reply = format!("{user} {digest}");
                let encoded = STANDARD.encode(reply.as_bytes());
                self.transport
                    .write_all(format!("{encoded}\r\n").as_bytes())?;
                let resp = self.read_tagged_response(&tag)?;
                if resp.status == StatusKind::Ok {
                    return Ok(());
                }
                return Err(format!("CRAM-MD5 authentication failed: {}", resp.text));
            }
        }

        if secure && !self.transport.is_tls {
            return Err(
                "Can not authenticate to IMAP server: secure authentication required".to_owned(),
            );
        }

        // Try AUTHENTICATE PLAIN if advertised and not disabled
        if self.has_capability("AUTH=PLAIN") && !Self::is_auth_disabled(disabled, "PLAIN") {
            let authzid = self.spec.authuser.as_deref().unwrap_or("");
            let mut payload = Vec::new();
            payload.extend_from_slice(authzid.as_bytes());
            payload.push(0);
            payload.extend_from_slice(user.as_bytes());
            payload.push(0);
            payload.extend_from_slice(password.as_bytes());
            let b64 = STANDARD.encode(&payload);

            let tag = self.next_tag();
            if self.has_capability("SASL-IR") {
                self.transport
                    .write_all(format!("{tag} AUTHENTICATE PLAIN {b64}\r\n").as_bytes())?;
            } else {
                self.transport
                    .write_all(format!("{tag} AUTHENTICATE PLAIN\r\n").as_bytes())?;
                let cont = self.read_imap_line()?;
                if !cont.raw_text.starts_with('+') {
                    return Err(format!("PLAIN authentication rejected: {}", cont.raw_text));
                }
                self.transport.write_all(format!("{b64}\r\n").as_bytes())?;
            }
            let resp = self.read_tagged_response(&tag)?;
            if resp.status == StatusKind::Ok {
                return Ok(());
            }
            return Err(format!("Authentication failed: {}", resp.text));
        }

        // Fallback to LOGIN command
        if self.has_capability("LOGINDISABLED") {
            return Err("IMAP server has LOGINDISABLED".to_owned());
        }
        let cmd = format!(
            "LOGIN {} {}",
            quote_imap_str(user),
            quote_imap_str(password)
        );
        let resp = self.command(&cmd)?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(format!("Authentication failed: {}", resp.text))
        }
    }

    pub(super) fn select_mailbox(&mut self, mailbox: &str, readonly: bool) -> Result<(), String> {
        let verb = if readonly { "EXAMINE" } else { "SELECT" };
        let resp = self.command(&format!("{verb} {}", quote_imap_str(mailbox)))?;
        if resp.status != StatusKind::Ok {
            return Err(format!("Can't open mailbox {mailbox}: {}", resp.text));
        }
        self.selected_mailbox = Some(mailbox.to_owned());
        self.readonly = readonly || resp.text.to_ascii_uppercase().contains("[READ-ONLY]");
        self.uid_cache.clear();
        Ok(())
    }

    pub(super) fn reopen(&mut self, spec: MailboxSpec, flags: i64) -> Result<(), String> {
        self.spec = spec;
        if (flags & OP_HALFOPEN) != 0 || self.spec.mailbox.is_empty() {
            if self.selected_mailbox.is_some() {
                let _ = self.command("UNSELECT");
                self.selected_mailbox = None;
                self.exists = 0;
                self.recent = 0;
                self.uid_cache.clear();
            }
            return Ok(());
        }
        let ro = (flags & OP_READONLY) != 0 || self.spec.readonly;
        let mbox = self.spec.mailbox.clone();
        self.select_mailbox(&mbox, ro)
    }

    fn next_tag(&mut self) -> String {
        self.tag_counter += 1;
        format!("A{:04}", self.tag_counter)
    }

    pub(super) fn command(&mut self, cmd: &str) -> Result<CommandResponse, String> {
        let tag = self.next_tag();
        self.transport
            .write_all(format!("{tag} {cmd}\r\n").as_bytes())?;
        self.read_tagged_response(&tag)
    }

    pub(super) fn command_with_literal(
        &mut self,
        prefix: &str,
        literal: &[u8],
    ) -> Result<CommandResponse, String> {
        let tag = self.next_tag();
        let line = format!("{tag} {prefix} {{{}}}\r\n", literal.len());
        self.transport.write_all(line.as_bytes())?;

        // Wait for continuation `+` (handling any untagged lines before it)
        loop {
            let resp_line = self.read_imap_line()?;
            if resp_line.raw_text.starts_with('+') {
                break;
            }
            if resp_line.raw_text.starts_with(&format!("{tag} ")) {
                return Ok(self.finish_tagged_line(&tag, &resp_line.raw_text, Vec::new()));
            }
            self.process_untagged_side_effects(&resp_line);
        }

        self.transport.write_all(literal)?;
        self.transport.write_all(b"\r\n")?;
        self.read_tagged_response(&tag)
    }

    fn read_tagged_response(&mut self, tag: &str) -> Result<CommandResponse, String> {
        let mut untagged = Vec::new();
        let tag_prefix = format!("{tag} ");
        loop {
            let line = self.read_imap_line()?;
            if line.raw_text.starts_with(&tag_prefix) {
                return Ok(self.finish_tagged_line(tag, &line.raw_text, untagged));
            }
            self.process_untagged_side_effects(&line);
            untagged.push(line);
        }
    }

    fn finish_tagged_line(
        &mut self,
        tag: &str,
        raw: &str,
        untagged: Vec<RawImapLine>,
    ) -> CommandResponse {
        self.check_alert_in_line(raw);
        let rest = raw.strip_prefix(tag).unwrap_or(raw).trim_start();
        let (status, text) = if let Some(t) = strip_prefix_ci(rest, "OK") {
            (StatusKind::Ok, t.trim_start().to_owned())
        } else if let Some(t) = strip_prefix_ci(rest, "NO") {
            let msg = t.trim_start().to_owned();
            self.errors.push(msg.clone());
            (StatusKind::No, msg)
        } else {
            let msg = strip_prefix_ci(rest, "BAD")
                .unwrap_or(rest)
                .trim_start()
                .to_owned();
            self.errors.push(msg.clone());
            (StatusKind::Bad, msg)
        };
        CommandResponse {
            status,
            text,
            untagged,
        }
    }

    fn process_untagged_side_effects(&mut self, line: &RawImapLine) {
        self.check_alert_in_line(&line.raw_text);
        // `* N EXISTS`, `* N RECENT`, `* N EXPUNGE`, `* OK [UIDVALIDITY N]`, `* OK [UIDNEXT N]`
        if line.tokens.len() >= 3
            && line.tokens[0].as_str() == Some("*")
            && let Some(n) = line.tokens[1].as_i64()
            && let Some(kw) = line.tokens[2].as_str()
        {
            if kw.eq_ignore_ascii_case("EXISTS") {
                self.exists = n;
            } else if kw.eq_ignore_ascii_case("RECENT") {
                self.recent = n;
            } else if kw.eq_ignore_ascii_case("EXPUNGE") {
                if self.exists > 0 {
                    self.exists -= 1;
                }
                self.uid_cache.clear();
            }
        }
        let upper = line.raw_text.to_ascii_uppercase();
        if let Some(pos) = upper.find("[UIDVALIDITY ")
            && let Some(end) = upper[pos..].find(']')
            && let Ok(v) = upper[pos + 13..pos + end].trim().parse::<i64>()
        {
            self.uidvalidity = v;
        }
        if let Some(pos) = upper.find("[UIDNEXT ")
            && let Some(end) = upper[pos..].find(']')
            && let Ok(v) = upper[pos + 9..pos + end].trim().parse::<i64>()
        {
            self.uidnext = v;
        }
    }

    /// Read a complete IMAP response line, transparently consuming any `{N}` literals.
    fn read_imap_line(&mut self) -> Result<RawImapLine, String> {
        let mut segments: Vec<LineSeg> = Vec::new();
        let mut raw_text = String::new();

        loop {
            let line_bytes = self.transport.read_line()?;
            let text = String::from_utf8_lossy(&line_bytes).into_owned();
            if raw_text.is_empty() {
                raw_text = text.clone();
            }
            if let Some((prefix, lit_len)) = split_trailing_literal(&text) {
                segments.push(LineSeg::Text(prefix.to_owned()));
                let lit_bytes = self.transport.read_exact(lit_len)?;
                segments.push(LineSeg::Literal(lit_bytes));
            } else {
                segments.push(LineSeg::Text(text));
                break;
            }
        }

        let tokens = parse_imap_segments(&segments);
        Ok(RawImapLine { tokens, raw_text })
    }

    pub(super) fn ping(&mut self) -> bool {
        if !self.transport.is_alive() {
            return false;
        }
        matches!(
            self.command("NOOP"),
            Ok(resp) if resp.status == StatusKind::Ok
        )
    }

    pub(super) fn check(&mut self) -> Result<(), String> {
        let resp = self.command("CHECK")?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn expunge(&mut self) -> Result<(), String> {
        let resp = self.command("EXPUNGE")?;
        self.uid_cache.clear();
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn close(&mut self, expunge: bool) {
        if expunge && self.selected_mailbox.is_some() {
            let _ = self.command("CLOSE");
        }
        let _ = self.command("LOGOUT");
        self.transport.close();
        self.selected_mailbox = None;
    }

    pub(super) fn list_mailboxes(
        &mut self,
        cmd_verb: &str,
        reference: &str,
        pattern: &str,
    ) -> Result<Vec<ListEntry>, String> {
        let resp = self.command(&format!(
            "{cmd_verb} {} {}",
            quote_imap_str(reference),
            quote_imap_str(pattern)
        ))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        let mut entries = Vec::new();
        for line in &resp.untagged {
            // `* LIST (\HasNoChildren) "/" "INBOX"`
            if line.tokens.len() >= 5
                && line.tokens[0].as_str() == Some("*")
                && line.tokens[1]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(cmd_verb))
            {
                let mut attrs = 0i64;
                if let SExpr::List(flag_list) = &line.tokens[2] {
                    for f in flag_list {
                        if let Some(fs) = f.as_str() {
                            match fs.to_ascii_lowercase().as_str() {
                                "\\noinferiors" => attrs |= LATT_NOINFERIORS,
                                "\\noselect" => attrs |= LATT_NOSELECT,
                                "\\marked" => attrs |= LATT_MARKED,
                                "\\unmarked" => attrs |= LATT_UNMARKED,
                                "\\referral" => attrs |= LATT_REFERRAL,
                                "\\haschildren" => attrs |= LATT_HASCHILDREN,
                                "\\hasnochildren" => attrs |= LATT_HASNOCHILDREN,
                                _ => {}
                            }
                        }
                    }
                }
                let delimiter = match &line.tokens[3] {
                    SExpr::Nil => String::new(),
                    other => other.as_str().unwrap_or("").to_owned(),
                };
                let name = line.tokens[4].as_str().unwrap_or("").to_owned();
                entries.push(ListEntry {
                    name,
                    delimiter,
                    attributes: attrs,
                });
            }
        }
        Ok(entries)
    }

    pub(super) fn status(&mut self, mailbox: &str, flags: i64) -> Result<StatusInfo, String> {
        let mut items = Vec::new();
        if (flags & SA_MESSAGES) != 0 {
            items.push("MESSAGES");
        }
        if (flags & SA_RECENT) != 0 {
            items.push("RECENT");
        }
        if (flags & SA_UNSEEN) != 0 {
            items.push("UNSEEN");
        }
        if (flags & SA_UIDNEXT) != 0 {
            items.push("UIDNEXT");
        }
        if (flags & SA_UIDVALIDITY) != 0 {
            items.push("UIDVALIDITY");
        }
        if items.is_empty() {
            items.push("MESSAGES");
        }
        let resp = self.command(&format!(
            "STATUS {} ({})",
            quote_imap_str(mailbox),
            items.join(" ")
        ))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        let mut info = StatusInfo::default();
        for line in &resp.untagged {
            if line.tokens.len() >= 4
                && line.tokens[0].as_str() == Some("*")
                && line.tokens[1]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("STATUS"))
                && let Some(SExpr::List(pairs)) = line.tokens.last()
            {
                let mut iter = pairs.iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    let val = v.as_i64().unwrap_or(0);
                    match k.as_str().unwrap_or("").to_ascii_uppercase().as_str() {
                        "MESSAGES" => {
                            info.messages = val;
                            info.flags |= SA_MESSAGES;
                        }
                        "RECENT" => {
                            info.recent = val;
                            info.flags |= SA_RECENT;
                        }
                        "UNSEEN" => {
                            info.unseen = val;
                            info.flags |= SA_UNSEEN;
                        }
                        "UIDNEXT" => {
                            info.uidnext = val;
                            info.flags |= SA_UIDNEXT;
                        }
                        "UIDVALIDITY" => {
                            info.uidvalidity = val;
                            info.flags |= SA_UIDVALIDITY;
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(info)
    }

    pub(super) fn create_mailbox(&mut self, mailbox: &str) -> Result<(), String> {
        let resp = self.command(&format!("CREATE {}", quote_imap_str(mailbox)))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn rename_mailbox(&mut self, from: &str, to: &str) -> Result<(), String> {
        let resp = self.command(&format!(
            "RENAME {} {}",
            quote_imap_str(from),
            quote_imap_str(to)
        ))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn delete_mailbox(&mut self, mailbox: &str) -> Result<(), String> {
        let resp = self.command(&format!("DELETE {}", quote_imap_str(mailbox)))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn subscribe(&mut self, mailbox: &str) -> Result<(), String> {
        let resp = self.command(&format!("SUBSCRIBE {}", quote_imap_str(mailbox)))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn unsubscribe(&mut self, mailbox: &str) -> Result<(), String> {
        let resp = self.command(&format!("UNSUBSCRIBE {}", quote_imap_str(mailbox)))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn append(
        &mut self,
        mailbox: &str,
        message: &[u8],
        flags: Option<&str>,
        internal_date: Option<&str>,
    ) -> Result<(), String> {
        let mut prefix = format!("APPEND {}", quote_imap_str(mailbox));
        if let Some(f) = flags
            && !f.trim().is_empty()
        {
            let trimmed = f.trim();
            if trimmed.starts_with('(') && trimmed.ends_with(')') {
                prefix.push(' ');
                prefix.push_str(trimmed);
            } else {
                prefix.push_str(&format!(" ({trimmed})"));
            }
        }
        if let Some(dt) = internal_date
            && !dt.trim().is_empty()
        {
            prefix.push(' ');
            prefix.push_str(&quote_imap_str(dt.trim()));
        }
        let resp = self.command_with_literal(&prefix, message)?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn fetch(
        &mut self,
        sequence: &str,
        items: &str,
        use_uid: bool,
    ) -> Result<Vec<FetchItem>, String> {
        let verb = if use_uid { "UID FETCH" } else { "FETCH" };
        let resp = self.command(&format!("{verb} {sequence} ({items})"))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        let mut out = Vec::new();
        for line in &resp.untagged {
            if line.tokens.len() >= 4
                && line.tokens[0].as_str() == Some("*")
                && let Some(msgno) = line.tokens[1].as_i64()
                && line.tokens[2]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("FETCH"))
                && let SExpr::List(attrs) = &line.tokens[3]
            {
                let item = parse_fetch_attrs(msgno, attrs);
                if let Some(uid) = item.uid {
                    self.uid_cache.insert(msgno, uid);
                }
                out.push(item);
            }
        }
        Ok(out)
    }

    pub(super) fn store_flags(
        &mut self,
        sequence: &str,
        add: bool,
        flag_str: &str,
        use_uid: bool,
    ) -> Result<(), String> {
        let verb = if use_uid { "UID STORE" } else { "STORE" };
        let op = if add {
            "+FLAGS.SILENT"
        } else {
            "-FLAGS.SILENT"
        };
        let trimmed = flag_str.trim();
        let flag_list = if trimmed.starts_with('(') && trimmed.ends_with(')') {
            trimmed.to_owned()
        } else {
            format!("({trimmed})")
        };
        let resp = self.command(&format!("{verb} {sequence} {op} {flag_list}"))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn copy_messages(
        &mut self,
        sequence: &str,
        dest_mailbox: &str,
        use_uid: bool,
        is_move: bool,
    ) -> Result<(), String> {
        if is_move && self.has_capability("MOVE") {
            let verb = if use_uid { "UID MOVE" } else { "MOVE" };
            let resp = self.command(&format!(
                "{verb} {sequence} {}",
                quote_imap_str(dest_mailbox)
            ))?;
            if resp.status == StatusKind::Ok {
                self.uid_cache.clear();
                return Ok(());
            }
            return Err(resp.text);
        }
        let verb = if use_uid { "UID COPY" } else { "COPY" };
        let resp = self.command(&format!(
            "{verb} {sequence} {}",
            quote_imap_str(dest_mailbox)
        ))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        if is_move {
            self.store_flags(sequence, true, "\\Deleted", use_uid)?;
        }
        Ok(())
    }

    pub(super) fn uid_for_msgno(&mut self, msgno: i64) -> Result<i64, String> {
        if let Some(&uid) = self.uid_cache.get(&msgno) {
            return Ok(uid);
        }
        let items = self.fetch(&msgno.to_string(), "UID", false)?;
        items
            .into_iter()
            .find_map(|i| i.uid)
            .ok_or_else(|| "Unable to fetch UID".to_owned())
    }

    pub(super) fn msgno_for_uid(&mut self, uid: i64) -> Result<i64, String> {
        for (&m, &u) in &self.uid_cache {
            if u == uid {
                return Ok(m);
            }
        }
        let items = self.fetch(&uid.to_string(), "UID", true)?;
        Ok(items
            .into_iter()
            .find(|i| i.uid == Some(uid))
            .map_or(0, |i| i.msgno))
    }

    pub(super) fn search(
        &mut self,
        criteria: &str,
        use_uid: bool,
        charset: &str,
    ) -> Result<Vec<i64>, String> {
        let verb = if use_uid { "UID SEARCH" } else { "SEARCH" };
        let cmd = if !charset.is_empty() {
            format!("{verb} CHARSET {} {criteria}", quote_imap_str(charset))
        } else {
            format!("{verb} {criteria}")
        };
        let resp = self.command(&cmd)?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        let mut results = Vec::new();
        for line in &resp.untagged {
            if line.tokens.len() >= 2
                && line.tokens[0].as_str() == Some("*")
                && line.tokens[1]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("SEARCH"))
            {
                for tok in &line.tokens[2..] {
                    if let Some(n) = tok.as_i64() {
                        results.push(n);
                    }
                }
            }
        }
        Ok(results)
    }

    pub(super) fn sort(
        &mut self,
        criteria: i64,
        reverse: bool,
        flags: i64,
        search_criteria: Option<&str>,
        charset: Option<&str>,
    ) -> Result<Vec<i64>, String> {
        let use_uid = (flags & SE_UID) != 0;
        let no_server = (flags & SO_NOSERVER) != 0;
        let search = search_criteria
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("ALL");
        let cs = charset.filter(|s| !s.trim().is_empty()).unwrap_or("UTF-8");

        if !no_server && self.has_capability("SORT") {
            let key = match criteria {
                SORTDATE => "DATE",
                SORTARRIVAL => "ARRIVAL",
                SORTFROM => "FROM",
                SORTSUBJECT => "SUBJECT",
                SORTTO => "TO",
                SORTCC => "CC",
                SORTSIZE => "SIZE",
                _ => return Err("Invalid sort criteria".to_owned()),
            };
            let sort_spec = if reverse {
                format!("REVERSE {key}")
            } else {
                key.to_owned()
            };
            let verb = if use_uid { "UID SORT" } else { "SORT" };
            let resp = self.command(&format!("{verb} ({sort_spec}) {cs} {search}"))?;
            if resp.status == StatusKind::Ok {
                let mut ids = Vec::new();
                for line in &resp.untagged {
                    if line.tokens.len() >= 2
                        && line.tokens[0].as_str() == Some("*")
                        && line.tokens[1]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case("SORT"))
                    {
                        for tok in &line.tokens[2..] {
                            if let Some(n) = tok.as_i64() {
                                ids.push(n);
                            }
                        }
                    }
                }
                return Ok(ids);
            }
        }

        // Client-side sort fallback
        let matched = self.search(search, use_uid, "")?;
        if matched.is_empty() {
            return Ok(Vec::new());
        }
        let seq = matched
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let items = self.fetch(&seq, "UID INTERNALDATE RFC822.SIZE ENVELOPE", use_uid)?;
        let mut keyed: Vec<(i64, String, i64)> = items
            .into_iter()
            .map(|it| {
                let id = if use_uid {
                    it.uid.unwrap_or(it.msgno)
                } else {
                    it.msgno
                };
                let (skey, nkey) = sort_key_for_item(&it, criteria);
                (id, skey, nkey)
            })
            .collect();
        keyed.sort_by(|a, b| {
            a.2.cmp(&b.2)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        if reverse {
            keyed.reverse();
        }
        Ok(keyed.into_iter().map(|(id, _, _)| id).collect())
    }

    pub(super) fn thread(&mut self, use_uid: bool) -> Result<Vec<(String, i64)>, String> {
        let algo = if self.has_capability("THREAD=REFERENCES") {
            Some("REFERENCES")
        } else if self.has_capability("THREAD=ORDEREDSUBJECT") {
            Some("ORDEREDSUBJECT")
        } else {
            None
        };

        if let Some(algo) = algo {
            let verb = if use_uid { "UID THREAD" } else { "THREAD" };
            let resp = self.command(&format!("{verb} {algo} UTF-8 ALL"))?;
            if resp.status == StatusKind::Ok {
                for line in &resp.untagged {
                    if line.tokens.len() >= 2
                        && line.tokens[0].as_str() == Some("*")
                        && line.tokens[1]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case("THREAD"))
                    {
                        let mut out = Vec::new();
                        let mut node_idx = 0usize;
                        let trees = &line.tokens[2..];
                        flatten_thread_trees(trees, &mut node_idx, &mut out);
                        return Ok(out);
                    }
                }
                return Ok(Vec::new());
            }
        }

        // Fallback: each message is its own single-node thread
        let ids = self.search("ALL", use_uid, "")?;
        let mut out = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            out.push((format!("{i}.num"), *id));
            out.push((format!("{i}.next"), 0));
            out.push((format!("{i}.branch"), 0));
        }
        Ok(out)
    }

    pub(super) fn get_quota(
        &mut self,
        quota_root: &str,
    ) -> Result<HashMap<String, QuotaResource>, String> {
        let resp = self.command(&format!("GETQUOTA {}", quote_imap_str(quota_root)))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        Ok(parse_quota_responses(&resp.untagged))
    }

    pub(super) fn get_quotaroot(
        &mut self,
        mailbox: &str,
    ) -> Result<HashMap<String, QuotaResource>, String> {
        let resp = self.command(&format!("GETQUOTAROOT {}", quote_imap_str(mailbox)))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        Ok(parse_quota_responses(&resp.untagged))
    }

    pub(super) fn set_quota(&mut self, quota_root: &str, mailbox_size: i64) -> Result<(), String> {
        let limit_spec = if mailbox_size < 0 {
            "()".to_owned()
        } else {
            format!("(STORAGE {mailbox_size})")
        };
        let resp = self.command(&format!(
            "SETQUOTA {} {limit_spec}",
            quote_imap_str(quota_root)
        ))?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }

    pub(super) fn getacl(&mut self, mailbox: &str) -> Result<Vec<(String, String)>, String> {
        let resp = self.command(&format!("GETACL {}", quote_imap_str(mailbox)))?;
        if resp.status != StatusKind::Ok {
            return Err(resp.text);
        }
        let mut out = Vec::new();
        for line in &resp.untagged {
            // `* ACL "INBOX" "user1" "lrswipkxtea" ...`
            if line.tokens.len() >= 3
                && line.tokens[0].as_str() == Some("*")
                && line.tokens[1]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("ACL"))
            {
                let mut iter = line.tokens[3..].iter();
                while let (Some(id), Some(rights)) = (iter.next(), iter.next()) {
                    if let (Some(id_s), Some(r_s)) = (id.as_str(), rights.as_str()) {
                        out.push((id_s.to_owned(), r_s.to_owned()));
                    }
                }
            }
        }
        Ok(out)
    }

    pub(super) fn setacl(
        &mut self,
        mailbox: &str,
        user_id: &str,
        rights: &str,
    ) -> Result<(), String> {
        let cmd = if rights.is_empty() {
            format!(
                "DELETEACL {} {}",
                quote_imap_str(mailbox),
                quote_imap_str(user_id)
            )
        } else {
            format!(
                "SETACL {} {} {}",
                quote_imap_str(mailbox),
                quote_imap_str(user_id),
                quote_imap_str(rights)
            )
        };
        let resp = self.command(&cmd)?;
        if resp.status == StatusKind::Ok {
            Ok(())
        } else {
            Err(resp.text)
        }
    }
}

fn flatten_thread_trees(trees: &[SExpr], next_idx: &mut usize, out: &mut Vec<(String, i64)>) {
    fn walk_list(items: &[SExpr], next_idx: &mut usize, out: &mut Vec<(String, i64)>) -> i64 {
        if items.is_empty() {
            return 0;
        }
        let first_node = *next_idx as i64;
        let mut prev_idx: Option<usize> = None;

        let mut i = 0;
        while i < items.len() {
            match &items[i] {
                SExpr::Atom(s) => {
                    let msg_num = s.parse::<i64>().unwrap_or(0);
                    let my_idx = *next_idx;
                    *next_idx += 1;
                    if let Some(p) = prev_idx {
                        // patch previous node's `.next`
                        for (k, v) in out.iter_mut().rev() {
                            if *k == format!("{p}.next") {
                                *v = my_idx as i64;
                                break;
                            }
                        }
                    }
                    out.push((format!("{my_idx}.num"), msg_num));
                    out.push((format!("{my_idx}.next"), 0));
                    out.push((format!("{my_idx}.branch"), 0));
                    prev_idx = Some(my_idx);
                }
                SExpr::List(sub) => {
                    let branch_root = walk_list(sub, next_idx, out);
                    if let Some(p) = prev_idx {
                        for (k, v) in out.iter_mut().rev() {
                            if *k == format!("{p}.branch") {
                                *v = branch_root;
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        first_node
    }

    let mut prev_root_idx: Option<usize> = None;
    for tree in trees {
        let root_idx = *next_idx;
        if let Some(prev) = prev_root_idx {
            for (k, v) in out.iter_mut().rev() {
                if *k == format!("{prev}.branch") && *v == 0 {
                    *v = root_idx as i64;
                    break;
                }
            }
        }
        match tree {
            SExpr::List(items) => {
                walk_list(items, next_idx, out);
                prev_root_idx = Some(root_idx);
            }
            SExpr::Atom(s) => {
                let msg_num = s.parse::<i64>().unwrap_or(0);
                *next_idx += 1;
                out.push((format!("{root_idx}.num"), msg_num));
                out.push((format!("{root_idx}.next"), 0));
                out.push((format!("{root_idx}.branch"), 0));
                prev_root_idx = Some(root_idx);
            }
            _ => {}
        }
    }
}

fn parse_quota_responses(untagged: &[RawImapLine]) -> HashMap<String, QuotaResource> {
    let mut map = HashMap::new();
    for line in untagged {
        // `* QUOTA "root" (STORAGE 10 512 MESSAGE 5 100)`
        if line.tokens.len() >= 4
            && line.tokens[0].as_str() == Some("*")
            && line.tokens[1]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("QUOTA"))
            && let Some(SExpr::List(items)) = line.tokens.last()
        {
            let mut idx = 0;
            while idx + 2 < items.len() {
                if let (Some(name), Some(usage), Some(limit)) = (
                    items[idx].as_str(),
                    items[idx + 1].as_i64(),
                    items[idx + 2].as_i64(),
                ) {
                    map.insert(name.to_ascii_uppercase(), QuotaResource { usage, limit });
                }
                idx += 3;
            }
        }
    }
    map
}

fn sort_key_for_item(item: &FetchItem, criteria: i64) -> (String, i64) {
    match criteria {
        SORTSIZE => (String::new(), item.size.unwrap_or(0)),
        SORTARRIVAL => (item.internaldate.clone().unwrap_or_default(), 0),
        SORTDATE => (envelope_field(&item.envelope, 0).unwrap_or_default(), 0),
        SORTSUBJECT => (
            envelope_field(&item.envelope, 1)
                .unwrap_or_default()
                .to_ascii_lowercase(),
            0,
        ),
        SORTFROM => (
            envelope_first_mailbox(&item.envelope, 2).unwrap_or_default(),
            0,
        ),
        SORTTO => (
            envelope_first_mailbox(&item.envelope, 5).unwrap_or_default(),
            0,
        ),
        SORTCC => (
            envelope_first_mailbox(&item.envelope, 6).unwrap_or_default(),
            0,
        ),
        _ => (String::new(), item.msgno),
    }
}

fn envelope_field(env: &Option<SExpr>, idx: usize) -> Option<String> {
    let SExpr::List(items) = env.as_ref()? else {
        return None;
    };
    items.get(idx)?.as_str().map(str::to_owned)
}

fn envelope_first_mailbox(env: &Option<SExpr>, idx: usize) -> Option<String> {
    let SExpr::List(items) = env.as_ref()? else {
        return None;
    };
    let SExpr::List(addrs) = items.get(idx)? else {
        return None;
    };
    let SExpr::List(first) = addrs.first()? else {
        return None;
    };
    first
        .get(2)
        .and_then(SExpr::as_str)
        .map(str::to_ascii_lowercase)
}

fn parse_fetch_attrs(msgno: i64, attrs: &[SExpr]) -> FetchItem {
    let mut item = FetchItem {
        msgno,
        ..Default::default()
    };
    let mut i = 0;
    while i + 1 < attrs.len() {
        let key = attrs[i].as_str().unwrap_or("").to_ascii_uppercase();
        let val = &attrs[i + 1];
        match key.as_str() {
            "UID" => item.uid = val.as_i64(),
            "RFC822.SIZE" => item.size = val.as_i64(),
            "INTERNALDATE" => item.internaldate = val.as_str().map(str::to_owned),
            "FLAGS" => {
                if let SExpr::List(fl) = val {
                    item.flags = fl
                        .iter()
                        .filter_map(|e| e.as_str().map(str::to_owned))
                        .collect();
                }
            }
            "ENVELOPE" => item.envelope = Some(val.clone()),
            "BODYSTRUCTURE" | "BODY" => {
                if matches!(val, SExpr::List(_)) {
                    item.bodystructure = parse_bodystructure(val);
                } else if let Some(bytes) = val.as_bytes() {
                    item.bodies.insert(key, bytes.to_vec());
                }
            }
            other => {
                if other.starts_with("BODY[") || other.starts_with("RFC822") {
                    if let Some(bytes) = val.as_bytes() {
                        item.bodies.insert(other.to_owned(), bytes.to_vec());
                    } else if matches!(val, SExpr::Nil) {
                        item.bodies.insert(other.to_owned(), Vec::new());
                    }
                }
            }
        }
        i += 2;
    }
    item
}

pub(super) fn quote_imap_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn hmac_md5_hex(key: &[u8], data: &[u8]) -> String {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Md5::digest(key);
        key_block[..16].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Md5::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Md5::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut hex = String::with_capacity(32);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn split_trailing_literal(line: &str) -> Option<(&str, usize)> {
    if !line.ends_with('}') {
        return None;
    }
    let open = line.rfind('{')?;
    let num_str = &line[open + 1..line.len() - 1];
    let num_str = num_str.strip_suffix('+').unwrap_or(num_str);
    let len = num_str.parse::<usize>().ok()?;
    Some((&line[..open], len))
}

enum LineSeg {
    Text(String),
    Literal(Vec<u8>),
}

/// Tokenize and parse an IMAP response line with interleaved literals into an `SExpr` sequence.
fn parse_imap_segments(segments: &[LineSeg]) -> Vec<SExpr> {
    enum RawTok {
        LParen,
        RParen,
        Atom(String),
        Str(Vec<u8>),
    }

    let mut toks = Vec::new();
    for seg in segments {
        match seg {
            LineSeg::Literal(bytes) => toks.push(RawTok::Str(bytes.clone())),
            LineSeg::Text(s) => {
                let bytes = s.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    let b = bytes[i];
                    if b == b' ' || b == b'\t' {
                        i += 1;
                        continue;
                    }
                    if b == b'(' {
                        toks.push(RawTok::LParen);
                        i += 1;
                        continue;
                    }
                    if b == b')' {
                        toks.push(RawTok::RParen);
                        i += 1;
                        continue;
                    }
                    if b == b'"' {
                        i += 1;
                        let mut val = Vec::new();
                        while i < bytes.len() {
                            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                                val.push(bytes[i + 1]);
                                i += 2;
                            } else if bytes[i] == b'"' {
                                i += 1;
                                break;
                            } else {
                                val.push(bytes[i]);
                                i += 1;
                            }
                        }
                        toks.push(RawTok::Str(val));
                        continue;
                    }
                    // Atom (including bracketed sections like `BODY[HEADER.FIELDS (FROM TO)]` or `BODY[1.2]<0>`)
                    let start = i;
                    let mut bracket_depth = 0u32;
                    while i < bytes.len() {
                        let c = bytes[i];
                        if c == b'[' {
                            bracket_depth += 1;
                            i += 1;
                        } else if c == b']' && bracket_depth > 0 {
                            bracket_depth -= 1;
                            i += 1;
                        } else if bracket_depth == 0
                            && (c == b' ' || c == b'\t' || c == b'(' || c == b')')
                        {
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    let atom = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                    toks.push(RawTok::Atom(atom));
                }
            }
        }
    }

    let mut stack: Vec<Vec<SExpr>> = vec![Vec::new()];
    for tok in toks {
        match tok {
            RawTok::LParen => stack.push(Vec::new()),
            RawTok::RParen => {
                if stack.len() > 1 {
                    let list = stack.pop().unwrap();
                    stack.last_mut().unwrap().push(SExpr::List(list));
                }
            }
            RawTok::Atom(a) => {
                let expr = if a.eq_ignore_ascii_case("NIL") {
                    SExpr::Nil
                } else {
                    SExpr::Atom(a)
                };
                stack.last_mut().unwrap().push(expr);
            }
            RawTok::Str(b) => {
                stack.last_mut().unwrap().push(SExpr::Str(b));
            }
        }
    }
    while stack.len() > 1 {
        let list = stack.pop().unwrap();
        stack.last_mut().unwrap().push(SExpr::List(list));
    }
    stack.pop().unwrap_or_default()
}
