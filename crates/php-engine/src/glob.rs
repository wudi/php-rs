//! PHP's POSIX glob flags and byte-oriented path expansion.

#![forbid(unsafe_code)]

use crate::platform::OsStrExt;
use std::ffi::{CStr, OsStr};
use std::fs;
use std::path::{Path, PathBuf};

use ::glob::Pattern;

const ERR: i32 = 0x04;
const MARK: i32 = 0x08;
const NOCHECK: i32 = 0x10;
const NOSORT: i32 = 0x20;
const BRACE: i32 = 0x80;
const NOESCAPE: i32 = 0x1000;
pub const ONLYDIR: i64 = 1 << 30;
pub const AVAILABLE: i64 = (ERR | MARK | NOCHECK | NOSORT | BRACE | NOESCAPE) as i64 | ONLYDIR;

const PROTECTED: u16 = 0x100;
const PATH_MAX: usize = crate::platform::PATH_MAX as usize;

fn protected_pattern(pattern: &[u8], flags: i32) -> Vec<u16> {
    let mut bytes = pattern.iter().copied();
    let mut result = Vec::with_capacity(pattern.len());
    while let Some(byte) = bytes.next() {
        result.push(if byte == b'\\' && flags & NOESCAPE == 0 {
            u16::from(bytes.next().unwrap_or(byte)) | PROTECTED
        } else {
            byte.into()
        });
    }
    result
}

// The first balanced group is expanded in source order. Each arm is globbed
// and sorted independently, including the NOCHECK fallback.
fn brace_group(pattern: &[u16]) -> Option<(usize, Vec<usize>)> {
    let open = pattern.iter().position(|&c| c == u16::from(b'{'))?;
    if pattern == [u16::from(b'{'), u16::from(b'}')] {
        return None;
    }
    let mut depth = 0;
    let mut separators = Vec::new();
    let mut index = open + 1;
    while index < pattern.len() {
        match pattern[index] {
            91 => {
                if let Some(close) = pattern[index + 1..].iter().position(|&c| c == 93) {
                    index += close + 1;
                }
            }
            123 => depth += 1,
            125 if depth == 0 => {
                separators.push(index);
                return Some((open, separators));
            }
            125 => depth -= 1,
            44 if depth == 0 => separators.push(index),
            _ => {}
        }
        index += 1;
    }
    // PHP's bundled glob tries the prefix when the opening brace has no mate.
    Some((open, Vec::new()))
}

pub fn expand(cwd: &[u8], pattern: &CStr, flags: i32) -> Result<Vec<Vec<u8>>, i32> {
    if i64::from(flags) & !AVAILABLE != 0 {
        return Err(-2);
    }
    if pattern.to_bytes().len() >= PATH_MAX {
        return Ok(Vec::new());
    }

    let mut results = Vec::new();
    let mut pending = vec![protected_pattern(pattern.to_bytes(), flags)];
    while let Some(mut pattern) = pending.pop() {
        if flags & BRACE != 0
            && let Some((open, separators)) = brace_group(&pattern)
        {
            if let Some(&close) = separators.last() {
                for (&end, previous) in separators
                    .iter()
                    .rev()
                    .zip(separators.iter().rev().skip(1).copied().chain([open]))
                {
                    let mut arm = pattern[..open].to_vec();
                    arm.extend_from_slice(&pattern[previous + 1..end]);
                    arm.extend_from_slice(&pattern[close + 1..]);
                    pending.push(arm);
                }
                continue;
            }
            pattern.truncate(open);
        }

        let start = results.len();
        if let Some(components) = compile_path(&pattern, flags) {
            visit_path(cwd, &components, &mut Vec::new(), flags, &mut results)?;
        }
        if results.len() == start && flags & NOCHECK != 0 {
            results.push(pattern.iter().map(|&byte| byte as u8).collect());
        }
        if flags & NOSORT == 0 {
            results[start..].sort_unstable();
        }
    }
    Ok(results)
}

enum Component {
    Literal(Vec<u8>),
    Wildcard { matcher: Matcher, dot: bool },
}

fn compile_path(pattern: &[u16], flags: i32) -> Option<Vec<Component>> {
    let mut components = Vec::new();
    let mut remaining = pattern;
    while !remaining.is_empty() {
        let slash = remaining
            .iter()
            .position(|&byte| byte as u8 == b'/')
            .unwrap_or(remaining.len());
        let (segment, rest) = remaining.split_at(slash);
        if !segment.is_empty() {
            let (component, terminal) = compile_component(segment, flags)?;
            components.push(component);
            if terminal {
                break;
            }
        }
        let slashes = rest.iter().take_while(|&&byte| byte as u8 == b'/').count();
        if slashes != 0 {
            components.push(Component::Literal(vec![b'/'; slashes]));
        }
        remaining = &rest[slashes..];
    }
    Some(components)
}

fn resolve(cwd: &[u8], path: &[u8]) -> PathBuf {
    Path::new(OsStr::from_bytes(cwd)).join(OsStr::from_bytes(path))
}

fn visit_path(
    cwd: &[u8],
    mut components: &[Component],
    path: &mut Vec<u8>,
    flags: i32,
    out: &mut Vec<Vec<u8>>,
) -> Result<(), i32> {
    let start = path.len();
    while let Some((Component::Literal(bytes), tail)) = components.split_first() {
        path.extend_from_slice(bytes);
        components = tail;
    }
    if path.len() >= PATH_MAX {
        return Err(1);
    }
    if let Some((Component::Wildcard { matcher, dot }, tail)) = components.split_first() {
        let directory = if path.is_empty() {
            b"."
        } else {
            path.as_slice()
        };
        // The original glob shim passes no error callback. Directory open
        // failures therefore contribute no matches, including with GLOB_ERR.
        if let Ok(entries) = fs::read_dir(resolve(cwd, directory)) {
            let names = [b".".as_slice(), b"..".as_slice()]
                .into_iter()
                .take(if *dot { 2 } else { 0 })
                .map(|name| name.to_vec())
                .chain(
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().as_bytes().to_vec()),
                );
            let prefix_len = path.len();
            for name in names {
                if name.len() + prefix_len + 1 >= PATH_MAX {
                    return Err(1);
                }
                if (!name.starts_with(b".") || *dot) && matcher.matches(&name) {
                    path.extend_from_slice(&name);
                    visit_path(cwd, tail, path, flags, out)?;
                    path.truncate(prefix_len);
                }
            }
        }
    } else if !path.is_empty() {
        let file = resolve(cwd, path);
        if let Ok(metadata) = fs::symlink_metadata(&file) {
            let mut matched = path.clone();
            if flags & MARK != 0
                && !matched.ends_with(b"/")
                && (metadata.is_dir()
                    || (metadata.is_symlink() && fs::metadata(&file).is_ok_and(|m| m.is_dir())))
            {
                if matched.len() + 1 >= PATH_MAX {
                    return Err(1);
                }
                matched.push(b'/');
            }
            out.push(matched);
        }
    }
    path.truncate(start);
    Ok(())
}

// Encode each filename byte as one non-metacharacter. glob::Pattern then
// applies its character and range rules to bytes, even on non-UTF-8 paths.
fn symbol(byte: u8) -> char {
    char::from_u32(0xe000 + u32::from(byte)).unwrap()
}

struct Matcher {
    chunks: Vec<(usize, Pattern)>,
}

impl Matcher {
    fn matches(&self, name: &[u8]) -> bool {
        // Chunks have fixed widths. Fix the end chunks and find the earliest
        // fit for each middle chunk, avoiding recursive star backtracking.
        let symbols: String = name.iter().copied().map(symbol).collect();
        // The private-use alphabet has exactly three UTF-8 bytes per symbol.
        let mut chunks = self.chunks.iter();
        let Some((width, prefix)) = chunks.next() else {
            return false;
        };
        let Some(head) = symbols.get(..width * 3) else {
            return false;
        };
        if !prefix.matches(head) {
            return false;
        }
        let Some((suffix_width, suffix)) = chunks.next_back() else {
            return head.len() == symbols.len();
        };
        let end = symbols.len().saturating_sub(suffix_width * 3);
        if end < head.len() || !suffix.matches(&symbols[end..]) {
            return false;
        }
        let mut start = head.len();
        for (width, pattern) in chunks {
            let width = width * 3;
            let Some(offset) = (start..=end.saturating_sub(width))
                .step_by(3)
                .find(|&offset| {
                    offset + width <= end && pattern.matches(&symbols[offset..offset + width])
                })
            else {
                return false;
            };
            start = offset + width;
        }
        true
    }
}

fn compile_component(segment: &[u16], flags: i32) -> Option<(Component, bool)> {
    let mut chunks = Vec::new();
    let mut text = String::new();
    let mut width = 0;
    let mut wildcard = false;
    let mut terminal = false;
    let mut index = 0;
    while index < segment.len() {
        match segment[index] {
            42 => {
                wildcard = true;
                chunks.push((width, Pattern::new(&text).ok()?));
                text.clear();
                width = 0;
                index += 1;
                while segment.get(index) == Some(&42) {
                    index += 1;
                }
                continue;
            }
            63 => {
                wildcard = true;
                text.push('?');
            }
            91 => {
                if let Some((close, set, alnum)) = bracket(&segment[index + 1..], flags).ok()? {
                    wildcard = true;
                    text.push_str(&set);
                    index += close + 1;
                    terminal = alnum;
                } else {
                    text.push(symbol(b'['));
                }
            }
            byte => text.push(symbol(byte as u8)),
        }
        width += 1;
        index += 1;
        if terminal {
            break;
        }
    }
    if !wildcard {
        return Some((
            Component::Literal(segment.iter().map(|&byte| byte as u8).collect()),
            false,
        ));
    }
    chunks.push((width, Pattern::new(&text).ok()?));
    Some((
        Component::Wildcard {
            matcher: Matcher { chunks },
            dot: segment[0] as u8 == b'.',
        },
        terminal,
    ))
}

fn bracket(input: &[u16], flags: i32) -> Result<Option<(usize, String, bool)>, ()> {
    let negate = matches!(input.first(), Some(33 | 94));
    let mut index = usize::from(negate);
    if input
        .get(index + 1..)
        .is_none_or(|tail| !tail.contains(&93))
    {
        return Ok(None);
    }
    let mut set = [false; 256];
    let mut alnum = false;
    loop {
        let Some(&first) = input.get(index) else {
            return Ok(None);
        };
        if first == 91
            && input.get(index + 1) == Some(&58)
            && let Some(relative) = input[index + 2..].iter().position(|&byte| byte == 58)
        {
            let end = index + 2 + relative;
            if input.get(end + 1) == Some(&93) {
                let name: Vec<u8> = input[index + 2..end]
                    .iter()
                    .map(|&byte| byte as u8)
                    .collect();
                if let Some(predicate) = character_class(&name) {
                    // The bundled matcher uses zero for the alnum class index.
                    // Its path scanner stops there, but the matcher consumes
                    // the remainder of this bracket expression.
                    alnum |= name == b"alnum";
                    for byte in 0..=u8::MAX {
                        set[usize::from(byte)] |= predicate(byte);
                    }
                    index = end + 2;
                    if input.get(index) == Some(&93) {
                        break;
                    }
                    continue;
                }
                if flags & NOCHECK == 0 {
                    return Err(());
                }
            }
        }
        if input.get(index + 1) == Some(&45)
            && let Some(&last) = input.get(index + 2)
            && last != 93
        {
            for byte in (first as u8)..=(last as u8) {
                set[usize::from(byte)] = true;
            }
            index += 3;
        } else {
            set[usize::from(first as u8)] = true;
            index += 1;
        }
        if input.get(index) == Some(&93) {
            break;
        }
    }

    let mut pattern = String::from("[");
    if negate {
        pattern.push('!');
    }
    let mut byte = 0;
    while byte < set.len() {
        if !set[byte] {
            byte += 1;
            continue;
        }
        let start = byte;
        while byte + 1 < set.len() && set[byte + 1] {
            byte += 1;
        }
        pattern.push(symbol(start as u8));
        if byte != start {
            pattern.push('-');
            pattern.push(symbol(byte as u8));
        }
        byte += 1;
    }
    if pattern.len() == if negate { 2 } else { 1 } {
        // U+E100 is outside the encoded alphabet. This represents an
        // empty set while retaining the fixed width of a bracket expression.
        pattern.push('\u{e100}');
    }
    pattern.push(']');
    Ok(Some((index, pattern, alnum)))
}

fn character_class(name: &[u8]) -> Option<fn(u8) -> bool> {
    Some(match name {
        b"alnum" => |b| b.is_ascii_alphanumeric(),
        b"alpha" => |b| b.is_ascii_alphabetic(),
        b"blank" => |b| matches!(b, b' ' | b'\t'),
        b"cntrl" => |b| b.is_ascii_control(),
        b"digit" => |b| b.is_ascii_digit(),
        b"graph" => |b| b.is_ascii_graphic(),
        b"lower" => |b| b.is_ascii_lowercase(),
        b"print" => |b| b == b' ' || b.is_ascii_graphic(),
        b"punct" => |b| b.is_ascii_punctuation(),
        b"space" => |b| b == 0x0b || b.is_ascii_whitespace(),
        b"upper" => |b| b.is_ascii_uppercase(),
        b"xdigit" => |b| b.is_ascii_hexdigit(),
        _ => return None,
    })
}
