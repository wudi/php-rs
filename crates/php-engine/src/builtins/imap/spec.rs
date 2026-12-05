//! IMAP/POP3 mailbox specification parser: `{host[:port][/flags]}mailbox`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Protocol {
    Imap,
    Pop3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TlsMode {
    /// Implicit TLS on connect (`/ssl`)
    Implicit,
    /// Require STARTTLS / STLS (`/tls`)
    StartTlsRequired,
    /// Disable TLS completely (`/notls`)
    Plain,
    /// Opportunistic STARTTLS if server advertises it (c-client default)
    Opportunistic,
}

#[derive(Debug, Clone)]
pub(super) struct MailboxSpec {
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
    pub tls_mode: TlsMode,
    pub validate_cert: bool,
    pub readonly: bool,
    pub anonymous: bool,
    pub debug: bool,
    pub secure: bool,
    pub user_override: Option<String>,
    pub authuser: Option<String>,
    pub mailbox: String,
}

impl MailboxSpec {
    /// Parse a PHP `ext-imap` mailbox string `{host[:port][/flag...]}mailbox`.
    pub(super) fn parse(input: &str) -> Result<Self, String> {
        if !input.starts_with('{') {
            return Err(format!("Can't open mailbox {input}: no such mailbox"));
        }
        let close = input
            .find('}')
            .ok_or_else(|| format!("Can't open mailbox {input}: missing closing brace"))?;
        let spec_body = &input[1..close];
        let mailbox = input[close + 1..].to_owned();

        // Split host[:port] from /flags
        let (host_port, flags_part) = match spec_body.find('/') {
            Some(pos) => (&spec_body[..pos], &spec_body[pos + 1..]),
            None => (spec_body, ""),
        };

        let (host, explicit_port) = parse_host_port(host_port)?;
        if host.is_empty() {
            return Err("Missing host name in mailbox specification".to_owned());
        }

        let mut protocol = Protocol::Imap;
        let mut tls_mode = TlsMode::Opportunistic;
        let mut validate_cert = true;
        let mut readonly = false;
        let mut anonymous = false;
        let mut debug = false;
        let mut secure = false;
        let mut user_override = None;
        let mut authuser = None;

        if !flags_part.is_empty() {
            for flag in flags_part.split('/') {
                if flag.is_empty() {
                    continue;
                }
                let lower = flag.to_ascii_lowercase();
                if let Some(val) = lower.strip_prefix("user=") {
                    let orig_val = &flag[5..];
                    let _ = val;
                    user_override = Some(orig_val.to_owned());
                    continue;
                }
                if let Some(_val) = lower.strip_prefix("authuser=") {
                    authuser = Some(flag[9..].to_owned());
                    continue;
                }
                if let Some(svc) = lower.strip_prefix("service=") {
                    match svc {
                        "imap" | "imap2" | "imap2bis" | "imap4" | "imap4rev1" => {
                            protocol = Protocol::Imap;
                        }
                        "pop3" => protocol = Protocol::Pop3,
                        other => {
                            return Err(format!("Unsupported service in mailbox spec: {other}"));
                        }
                    }
                    continue;
                }
                match lower.as_str() {
                    "imap" | "imap2" | "imap2bis" | "imap4" | "imap4rev1" => {
                        protocol = Protocol::Imap;
                    }
                    "pop3" => protocol = Protocol::Pop3,
                    "ssl" => tls_mode = TlsMode::Implicit,
                    "tls" => {
                        if tls_mode != TlsMode::Implicit {
                            tls_mode = TlsMode::StartTlsRequired;
                        }
                    }
                    "notls" => {
                        if tls_mode != TlsMode::Implicit {
                            tls_mode = TlsMode::Plain;
                        }
                    }
                    "validate-cert" => validate_cert = true,
                    "novalidate-cert" => validate_cert = false,
                    "readonly" => readonly = true,
                    "anonymous" => anonymous = true,
                    "debug" => debug = true,
                    "secure" => secure = true,
                    "norsh" | "loser" => {}
                    "nntp" => {
                        return Err("NNTP protocol is not supported".to_owned());
                    }
                    _ => {}
                }
            }
        }

        let port = explicit_port.unwrap_or(match (protocol, tls_mode) {
            (Protocol::Imap, TlsMode::Implicit) => 993,
            (Protocol::Imap, _) => 143,
            (Protocol::Pop3, TlsMode::Implicit) => 995,
            (Protocol::Pop3, _) => 110,
        });

        Ok(Self {
            host,
            port,
            protocol,
            tls_mode,
            validate_cert,
            readonly,
            anonymous,
            debug,
            secure,
            user_override,
            authuser,
            mailbox,
        })
    }

    /// Format canonical `{host:port/flags}mailbox` string as returned by `imap_check` / `imap_mailboxmsginfo`.
    pub(super) fn canonical_name(&self) -> String {
        let mut s = format!("{{{}:{}", self.host, self.port);
        match self.protocol {
            Protocol::Imap => s.push_str("/imap"),
            Protocol::Pop3 => s.push_str("/pop3"),
        }
        match self.tls_mode {
            TlsMode::Implicit => s.push_str("/ssl"),
            TlsMode::StartTlsRequired => s.push_str("/tls"),
            TlsMode::Plain => s.push_str("/notls"),
            TlsMode::Opportunistic => {}
        }
        if !self.validate_cert {
            s.push_str("/novalidate-cert");
        }
        if let Some(ref u) = self.user_override {
            s.push_str("/user=\"");
            s.push_str(u);
            s.push('"');
        }
        s.push('}');
        s.push_str(&self.mailbox);
        s
    }
}

fn parse_host_port(s: &str) -> Result<(String, Option<u16>), String> {
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "Unclosed IPv6 literal in mailbox spec".to_owned())?;
        let host = rest[..end].to_owned();
        let after = &rest[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            Some(
                p.parse::<u16>()
                    .map_err(|_| format!("Invalid port in mailbox spec: {p}"))?,
            )
        } else if after.is_empty() {
            None
        } else {
            return Err(format!("Unexpected characters after IPv6 host: {after}"));
        };
        Ok((host, port))
    } else if let Some(colon) = s.rfind(':') {
        let host = s[..colon].to_owned();
        let p = &s[colon + 1..];
        let port = p
            .parse::<u16>()
            .map_err(|_| format!("Invalid port in mailbox spec: {p}"))?;
        Ok((host, Some(port)))
    } else {
        Ok((s.to_owned(), None))
    }
}
