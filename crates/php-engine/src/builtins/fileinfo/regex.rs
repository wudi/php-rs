//! Fileinfo's byte-oriented regular expressions.
#![forbid(unsafe_code)]
use super::regex_native::Pattern;
use pcre2_sys::{PCRE2_CASELESS, PCRE2_MULTILINE};

fn compile(pattern: &[u8], options: u32) -> Option<Pattern> {
    // Match libmagic's conversion to a delimited PHP pattern.
    let mut escaped = Vec::with_capacity(pattern.len() * 4);
    for &byte in pattern {
        match byte {
            b'~' => escaped.extend_from_slice(b"\\~"),
            0 => escaped.extend_from_slice(br"\x00"),
            _ => escaped.push(byte),
        }
    }
    Pattern::compile(&escaped, options)
}
pub(super) fn find(
    pattern: &[u8],
    input: &[u8],
    caseless: bool,
) -> Result<Option<(usize, usize)>, ()> {
    compile(
        pattern,
        PCRE2_MULTILINE | if caseless { PCRE2_CASELESS } else { 0 },
    )
    .ok_or(())?
    .find(input)
}
pub(super) fn validate(pattern: &[u8]) -> bool {
    compile(pattern, 0).is_some()
}
