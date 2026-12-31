//! The blocking and callback APIs share one editor. Never read ahead on the
//! descriptor: a PHP program may call stream_select or fgets between calls.
use super::{
    GNU, Vm, before_nul,
    completion::{self, Completion},
};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use unicode_width::UnicodeWidthStr;

pub(super) fn check_terminal() {
    let Ok(term) = std::env::var("TERM") else {
        return;
    };
    let Some(&initial) = term.as_bytes().first() else {
        return;
    };
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("TERMINFO") {
        dirs.push(PathBuf::from(path));
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(Path::new(&home).join(".terminfo"));
    }
    if let Some(paths) = std::env::var_os("TERMINFO_DIRS") {
        dirs.extend(std::env::split_paths(&paths));
    }
    dirs.extend(
        [
            "/etc/terminfo",
            "/lib/terminfo",
            "/usr/share/terminfo",
            "/usr/local/share/terminfo",
        ]
        .map(PathBuf::from),
    );
    let prefixes = [format!("{initial:02x}"), (initial as char).to_string()];
    if !term.contains('/')
        && dirs.iter().any(|dir| {
            prefixes
                .iter()
                .any(|prefix| dir.join(prefix).join(&term).is_file())
        })
    {
        return;
    }
    eprintln!("No entry for terminal type \"{term}\";\nusing dumb terminal settings.");
}

pub(super) struct Terminal(libc::termios);

impl Terminal {
    fn enter() -> Option<Self> {
        if !io::stdin().is_terminal() {
            return None;
        }
        let mut saved = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes saved on success. tcsetattr copies
        // the changed settings and does not retain the pointer.
        unsafe {
            if libc::tcgetattr(0, saved.as_mut_ptr()) != 0 {
                return None;
            }
            let saved = saved.assume_init();
            let mut raw = saved;
            raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
            raw.c_iflag &= !(libc::ICRNL | libc::IXON);
            raw.c_cc[libc::VMIN] = 1;
            raw.c_cc[libc::VTIME] = 0;
            (libc::tcsetattr(0, libc::TCSANOW, &raw) == 0).then_some(Self(saved))
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: these settings were read from stdin before editing.
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}

fn byte() -> Option<u8> {
    let mut b = 0u8;
    loop {
        // SAFETY: b is writable for exactly one byte.
        let count = unsafe { libc::read(0, std::ptr::from_mut(&mut b).cast(), 1) };
        if count >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return (count == 1).then_some(b);
        }
    }
}

fn character() -> Option<char> {
    let mut bytes = [0; 4];
    let mut used = 0;
    loop {
        let b = byte()?;
        if used == 0 && b.is_ascii() {
            return Some(b as char);
        }
        bytes[used] = b;
        used += 1;
        match std::str::from_utf8(&bytes[..used]) {
            Ok(s) => return s.chars().next(),
            Err(error) if error.error_len().is_none() => continue,
            Err(_) if used == 1 => used = 0,
            Err(_) => {
                // After a valid lead byte the macOS reference consumes up to
                // MB_LEN_MAX bytes before reporting a failed character read.
                #[cfg(target_os = "macos")]
                {
                    for _ in used..6 {
                        byte()?;
                    }
                    return None;
                }
                // The Linux reference retries the offending byte as a lead.
                #[cfg(not(target_os = "macos"))]
                {
                    if b.is_ascii() {
                        return Some(b as char);
                    }
                    bytes[0] = b;
                    used = usize::from((0xc2..=0xf4).contains(&b));
                }
            }
        }
    }
}

fn display(bytes: &[u8]) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.flush();
}

pub(super) enum Event {
    Line(Vec<u8>),
    Pending,
    Eof,
}

#[derive(Default)]
pub(super) struct Editor {
    terminal: Option<Rc<Terminal>>,
    prompt: Vec<u8>,
    line: String,
    cursor: usize,
    draft: String,
    recall: usize,
    killed: String,
    need_prompt: bool,
    buffered: bool,
    last_tab: bool,
    pipe_line: Vec<u8>,
}

impl Editor {
    pub fn new(state: &mut super::State, prompt: &[u8]) -> Self {
        // Nested readline calls and handler replacements share the original
        // settings. Only the last editor leaving the terminal restores them.
        let terminal = state.terminal.upgrade().or_else(|| {
            let terminal = Rc::new(Terminal::enter()?);
            state.terminal = Rc::downgrade(&terminal);
            Some(terminal)
        });
        let mut editor = Self {
            terminal,
            prompt: before_nul(prompt).to_vec(),
            ..Self::default()
        };
        if GNU {
            state.gnu.prompt.clone_from(&editor.prompt);
            state.gnu.terminal_name = std::env::var_os("TERM")
                .unwrap_or_default()
                .into_encoded_bytes();
            state.gnu.done = 0;
            state.point = 0;
            state.end = 0;
            state.line.clear();
        }
        editor.redisplay();
        editor
    }

    pub fn new_line(&mut self) {
        self.need_prompt = true;
    }

    pub fn needs_prompt(&self) -> bool {
        self.need_prompt
    }

    pub fn redisplay(&mut self) {
        if self.terminal.is_some() || GNU {
            display(&self.prompt);
            display(self.line.as_bytes());
            display(&vec![8; self.line[self.cursor..].width()]);
        }
        self.need_prompt = false;
    }

    fn finish(&mut self, vm: &mut Vm, terminator: Option<char>) -> Event {
        let mut line = std::mem::take(&mut self.line).into_bytes();
        if !GNU && let Some(b) = terminator {
            line.push(b as u8);
        }
        self.cursor = 0;
        self.recall = 0;
        self.need_prompt = true;
        vm.ext.readline.line.clone_from(&line);
        if GNU {
            vm.ext.readline.gnu.done = 1;
            vm.ext.readline.point = line.len() as i32;
            vm.ext.readline.end = line.len() as i32;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
            self.buffered = true;
        }
        Event::Line(line)
    }

    // GNU readline echoes a redirected input stream, including its prompt.
    // Keep the bytes intact when the input is not UTF-8. Never interpret
    // terminal signal keys on a pipe.
    fn gnu_pipe(&mut self, vm: &mut Vm, single: bool) -> Event {
        let mut line = std::mem::take(&mut self.pipe_line);
        loop {
            let pending = std::mem::take(&mut vm.ext.readline.gnu.pending);
            let next = if pending == 0 { byte() } else { Some(pending) };
            match next {
                None | Some(b'\n' | b'\r') => {
                    let eof = next.is_none() && line.is_empty();
                    self.need_prompt = true;
                    let state = &mut vm.ext.readline;
                    state.line.clone_from(&line);
                    state.point = line.len() as i32;
                    state.end = state.point;
                    state.gnu.done = 1;
                    if eof {
                        return Event::Eof;
                    }
                    display(b"\n");
                    return Event::Line(line);
                }
                Some(b'\t') => {
                    if let Ok(prefix) = std::str::from_utf8(&line)
                        && let Some(Completion::Insert(suffix) | Completion::Common(suffix)) =
                            completion::complete(vm, prefix, line.len(), false)
                    {
                        line.extend_from_slice(suffix.as_bytes());
                        display(suffix.as_bytes());
                    }
                    if vm.exception.is_some() || vm.exiting {
                        return Event::Eof;
                    }
                }
                Some(0) => {}
                Some(c) => {
                    line.push(c);
                    display(&[c]);
                }
            }
            if single {
                let mut poll = libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll points at one writable descriptor and the
                // zero timeout keeps callback reads from blocking for more.
                if unsafe { libc::poll(&mut poll, 1, 0) } <= 0 {
                    vm.ext.readline.line.clone_from(&line);
                    vm.ext.readline.point = line.len() as i32;
                    vm.ext.readline.end = line.len() as i32;
                    self.pipe_line = line;
                    return Event::Pending;
                }
            }
        }
    }

    fn pipe(&mut self, vm: &mut Vm, single: bool) -> Event {
        let mut nul = false;
        loop {
            match character() {
                None if self.line.is_empty() => return Event::Eof,
                None if single => {
                    vm.ext.readline.line = std::mem::take(&mut self.line).into_bytes();
                    return Event::Pending;
                }
                None => return self.finish(vm, None),
                Some('\n' | '\r') if nul => {
                    if self.line.is_empty() {
                        return Event::Eof;
                    }
                    return self.finish(vm, None);
                }
                Some('\n') => return self.finish(vm, Some('\n')),
                Some('\r') if !single => return self.finish(vm, Some('\r')),
                Some('\0') => nul = true,
                Some(c) if !nul => self.line.push(c),
                _ => {}
            }
            // In unbuffered non-terminal mode the wrapper publishes a single
            // character per call until the first newline switches to full lines.
            if single && !self.buffered {
                vm.ext.readline.line = std::mem::take(&mut self.line).into_bytes();
                return Event::Pending;
            }
        }
    }

    fn move_to(&mut self, pos: usize) {
        let span = &self.line[pos.min(self.cursor)..pos.max(self.cursor)];
        if span.width() > 4 && self.ansi() {
            let column =
                String::from_utf8_lossy(&self.prompt).width() + self.line[..pos].width() + 1;
            display(format!("\x1b[{column}G").as_bytes());
        } else if pos < self.cursor {
            display(&vec![8; span.width()]);
        } else {
            display(span.as_bytes());
        }
        self.cursor = pos;
    }

    fn ansi(&self) -> bool {
        std::env::var_os("TERM").is_some_and(|t| t != "dumb" && !t.is_empty())
    }

    // Repaint only the changed suffix, accounting for multi-column characters.
    fn replace(&mut self, start: usize, end: usize, text: &str) {
        self.move_to(start);
        let old = self.line[start..end].width();
        self.line.replace_range(start..end, text);
        self.cursor = start + text.len();
        let tail = &self.line[self.cursor..];
        let mut repaint = self.line.as_bytes()[start..].to_vec();
        let mut back = tail.width();
        if old > text.width() {
            if self.ansi() {
                repaint.extend_from_slice(b"\x1b[K");
            } else {
                let spaces = old - text.width();
                repaint.extend(std::iter::repeat_n(b' ', spaces));
                back += spaces;
            }
        }
        repaint.extend(std::iter::repeat_n(8, back));
        display(&repaint);
    }

    fn history(&mut self, vm: &Vm, older: bool) {
        let entries = &vm.ext.readline.history.0;
        if self.recall == 0 {
            self.draft.clone_from(&self.line);
        }
        if older && self.recall < entries.len() {
            self.recall += 1;
        } else if !older && self.recall > 0 {
            self.recall -= 1;
        } else {
            display(b"\x07");
            return;
        }
        self.recall = self.recall.min(entries.len());
        let text = if self.recall == 0 {
            self.draft.clone()
        } else {
            String::from_utf8_lossy(&entries[entries.len() - self.recall]).into_owned()
        };
        self.replace(0, self.line.len(), &text);
    }

    fn key(&mut self, vm: &mut Vm, c: char) -> Option<Event> {
        let repeated = std::mem::replace(&mut self.last_tab, c == '\t');
        let prev = self.line[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.cursor
            + self.line[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match c {
            '\r' | '\n' => {
                display(b"\n");
                return Some(self.finish(vm, Some('\n')));
            }
            '\x04' if self.line.is_empty() => {
                display(b"^D");
                return Some(Event::Eof);
            }
            '\x03' | '\x1a' | '\x1c' => {
                // Restore canonical input before delivering the terminal signal.
                self.terminal = None;
                let signal = match c {
                    '\x03' => libc::SIGINT,
                    '\x1a' => libc::SIGTSTP,
                    _ => libc::SIGQUIT,
                };
                // SAFETY: raise targets this thread with a valid signal.
                unsafe {
                    libc::raise(signal);
                }
                self.terminal = Terminal::enter().map(Rc::new);
                let Some(terminal) = &self.terminal else {
                    return Some(Event::Eof);
                };
                vm.ext.readline.terminal = Rc::downgrade(terminal);
            }
            '\x01' => self.move_to(0),
            '\x05' => self.move_to(self.line.len()),
            '\x02' if self.cursor > 0 => self.move_to(prev),
            '\x06' if next > self.cursor => self.move_to(next),
            '\x08' | '\x7f' if self.cursor > 0 => self.replace(prev, self.cursor, ""),
            '\x04' if next > self.cursor => self.replace(self.cursor, next, ""),
            '\x04' => display(b"\x07\x07"),
            '\x0b' => {
                self.killed = self.line[self.cursor..].to_owned();
                self.replace(self.cursor, self.line.len(), "");
            }
            '\x14' if self.cursor > 0 => {
                let end = next;
                let mut chars = self.line[..end].char_indices().rev();
                if let (Some((_, b)), Some((start, a))) = (chars.next(), chars.next()) {
                    self.replace(start, end, &format!("{b}{a}"));
                } else {
                    display(b"\x07");
                }
            }
            '\x15' => {
                self.killed.clone_from(&self.line);
                self.replace(0, self.line.len(), "");
            }
            '\x17' => {
                let prefix = self.line[..self.cursor].trim_end();
                let start =
                    prefix.len() - prefix.split_whitespace().next_back().unwrap_or("").len();
                self.killed = self.line[start..self.cursor].to_owned();
                self.replace(start, self.cursor, "");
            }
            '\x19' => self.replace(self.cursor, self.cursor, &self.killed.clone()),
            '\x0c' => {
                display(b"\x1b[H\x1b[2J");
                self.redisplay();
            }
            '\x10' | '\x0e' => self.history(vm, c == '\x10'),
            '\t' => match completion::complete(vm, &self.line, self.cursor, repeated) {
                Some(Completion::Insert(suffix)) => self.replace(self.cursor, self.cursor, &suffix),
                Some(Completion::Common(suffix)) => {
                    display(b"\x07");
                    self.replace(self.cursor, self.cursor, &suffix);
                }
                Some(Completion::List(names)) => {
                    display(b"\n");
                    display(names.as_bytes());
                    display(b"\n\r\x1b[K");
                    self.redisplay();
                }
                None => {}
            },
            _ if !c.is_control() => {
                self.replace(self.cursor, self.cursor, c.encode_utf8(&mut [0; 4]))
            }
            _ => display(b"\x07"),
        }
        None
    }

    pub fn read(&mut self, vm: &mut Vm, single: bool) -> Event {
        if self.terminal.is_none() {
            return if GNU {
                self.gnu_pipe(vm, single)
            } else {
                self.pipe(vm, single)
            };
        }
        if self.need_prompt {
            self.redisplay();
        }
        loop {
            let Some(mut c) = character() else {
                return Event::Eof;
            };
            if c == '\x1b' {
                c = escape_key().unwrap_or('\0');
            }
            if let Some(event) = self.key(vm, c) {
                return event;
            }
            if single && !matches!(vm.ext.readline.callback, Some((_, None))) {
                return Event::Pending;
            }
            if vm.exception.is_some() || vm.exiting {
                return Event::Eof;
            }
            if single && !self.buffered {
                vm.ext.readline.line = self.line.as_bytes().to_vec();
                return Event::Pending;
            }
        }
    }
}

fn escape_key() -> Option<char> {
    if !matches!(byte()?, b'[' | b'O') {
        return None;
    }
    Some(match byte()? {
        b'A' => '\x10',
        b'B' => '\x0e',
        b'C' => '\x06',
        b'D' => '\x02',
        b'H' => '\x01',
        b'F' => '\x05',
        b'1' | b'7' if byte()? == b'~' => '\x01',
        b'4' | b'8' if byte()? == b'~' => '\x05',
        b'3' if byte()? == b'~' => '\x04',
        _ => return None,
    })
}
