//! GNU history uses plain lines. EditLine V2 uses a header and vis-encoded records.
use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions, Permissions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(super) fn account_home() -> Option<PathBuf> {
    let mut storage = vec![0u8; 16384];
    let mut entry = std::mem::MaybeUninit::uninit();
    let mut result = std::ptr::null_mut();
    // SAFETY: getpwuid_r initializes the entry and writes strings into storage.
    // Copy the directory before either local goes out of scope.
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            entry.as_mut_ptr(),
            storage.as_mut_ptr().cast(),
            storage.len(),
            &mut result,
        ) != 0
            || result.is_null()
            || (*result).pw_dir.is_null()
        {
            return None;
        }
        Some(PathBuf::from(OsStr::from_bytes(
            CStr::from_ptr((*result).pw_dir).to_bytes(),
        )))
    }
}

const HEADER: &[u8] = b"_HiStOrY_V2_\n";

#[derive(Default)]
pub(super) struct History(pub Vec<Vec<u8>>);

impl History {
    pub fn add(&mut self, line: &[u8]) {
        self.0.push(super::before_nul(line).to_vec());
    }

    pub fn read(&mut self, path: &Path) -> io::Result<bool> {
        let mut reader = BufReader::new(File::open(path)?);
        if super::GNU {
            return self.read_gnu(reader);
        }
        let mut header = [0; HEADER.len()];
        if reader.read_exact(&mut header).is_err() || header != HEADER {
            return Ok(false);
        }
        let mut line = Vec::new();
        let initial = self.0.len();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            let record = line.strip_suffix(b"\n").unwrap_or(&line);
            let mut entry = decode(record);
            entry.truncate(super::before_nul(&entry).len());
            self.0.push(entry);
        }
        Ok(self.0.len() != initial)
    }

    fn read_gnu(&mut self, mut reader: impl BufRead) -> io::Result<bool> {
        let mut line = Vec::new();
        let mut first = true;
        let mut timestamps = false;
        loop {
            line.clear();
            reader.read_until(b'\n', &mut line)?;
            // Only complete records are imported. An empty file is valid.
            let Some(record) = line.strip_suffix(b"\n") else {
                return Ok(true);
            };
            let record = super::before_nul(record.strip_suffix(b"\r").unwrap_or(record));
            let timestamp = matches!(record, [b'#', b'0'..=b'9', ..]);
            if first {
                timestamps = timestamp;
                first = false;
            }
            if !record.is_empty() && !(timestamps && timestamp) {
                self.0.push(record.to_vec());
            }
        }
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        if file.metadata()?.is_file() {
            file.set_permissions(Permissions::from_mode(0o600))?;
        }
        let mut out = BufWriter::new(file);
        if super::GNU {
            for line in &self.0 {
                out.write_all(line)?;
                out.write_all(b"\n")?;
            }
            return out.flush();
        }
        out.write_all(HEADER)?;
        for line in &self.0 {
            for chunk in line.utf8_chunks() {
                for ch in chunk.valid().chars() {
                    if (ch as u32) <= 255 && write_escape(&mut out, ch as u8)? {
                        continue;
                    }
                    out.write_all(ch.encode_utf8(&mut [0; 4]).as_bytes())?;
                }
                for &b in chunk.invalid() {
                    if !write_escape(&mut out, b)? {
                        out.write_all(&[b])?;
                    }
                }
            }
            out.write_all(b"\n")?;
        }
        out.flush()
    }
}

// The reference uses vis on characters, falling back to individual bytes
// for invalid input. UTF-8 continuation bytes in printable text stay intact.
fn write_escape(out: &mut impl Write, b: u8) -> io::Result<bool> {
    match b {
        b' ' | b'\t' | b'\n' | b'\\' => write!(out, "\\{b:03o}")?,
        0..=31 | 127 => out.write_all(&[b'\\', b'^', b ^ 64])?,
        128..=159 => out.write_all(&[b'\\', b'M', b'^', b ^ 192])?,
        #[cfg(target_os = "macos")]
        173 => out.write_all(b"\\M--")?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn decode(mut input: &[u8]) -> Vec<u8> {
    let mut line = Vec::with_capacity(input.len());
    while let Some((&b, rest)) = input.split_first() {
        input = rest;
        if b != b'\\' {
            line.push(b);
            continue;
        }
        let Some((&escape, rest)) = input.split_first() else {
            break;
        };
        input = rest;
        let value = match escape {
            b'0'..=b'7' | b'x' => {
                let (radix, mut value) = if escape == b'x' {
                    (16, 0)
                } else {
                    (8, escape - b'0')
                };
                for _ in 0..2 {
                    let Some(digit) = input.first().and_then(|&c| (c as char).to_digit(radix))
                    else {
                        break;
                    };
                    value = value.wrapping_mul(radix as u8).wrapping_add(digit as u8);
                    input = &input[1..];
                }
                value
            }
            b'^' | b'M' => {
                let high = escape == b'M';
                let control = !high || input.starts_with(b"^");
                if high {
                    input = input.get(1..).unwrap_or_default();
                }
                let Some((&c, rest)) = input.split_first() else {
                    break;
                };
                input = rest;
                let low = if !control {
                    c
                } else if c == b'?' {
                    127
                } else {
                    c & 31
                };
                low | if high { 128 } else { 0 }
            }
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b's' => b' ',
            b'b' => 8,
            b'a' => 7,
            b'v' => 11,
            b'f' => 12,
            b'E' => 27,
            b'$' => continue,
            other => other,
        };
        line.push(value);
    }
    line
}
