//! Bounded, typed printf composition. Only validated single conversions reach C.
#![forbid(unsafe_code)]
use std::ffi::{CStr, CString, c_int};

#[derive(Clone, Copy)]
pub(super) enum Argument<'a> {
    Text(&'a CStr),
    Bytes(&'a [u8]),
    Signed(i32),
    Unsigned(u32),
    Signed64(i64),
    Unsigned64(u64),
    Size(usize),
    Float(f64),
}

pub(super) trait TextSource {
    fn bytes(&self) -> &[u8];
}
impl TextSource for CStr {
    fn bytes(&self) -> &[u8] {
        self.to_bytes_with_nul()
    }
}
impl TextSource for CString {
    fn bytes(&self) -> &[u8] {
        self.as_bytes_with_nul()
    }
}
impl TextSource for [u8] {
    fn bytes(&self) -> &[u8] {
        self
    }
}
impl<const N: usize> TextSource for [u8; N] {
    fn bytes(&self) -> &[u8] {
        self.as_slice()
    }
}
impl TextSource for Vec<u8> {
    fn bytes(&self) -> &[u8] {
        self.as_slice()
    }
}
impl<T: TextSource + ?Sized> TextSource for &T {
    fn bytes(&self) -> &[u8] {
        (**self).bytes()
    }
}
impl<T: TextSource + ?Sized> TextSource for &mut T {
    fn bytes(&self) -> &[u8] {
        (**self).bytes()
    }
}
impl<'a, T: TextSource + ?Sized> From<&'a T> for Argument<'a> {
    fn from(value: &'a T) -> Self {
        Self::Bytes(value.bytes())
    }
}
macro_rules! number {
    ($ty:ty, $variant:ident) => {
        impl From<$ty> for Argument<'_> {
            fn from(value: $ty) -> Self {
                Self::$variant(value)
            }
        }
    };
}
number!(i32, Signed);
number!(u32, Unsigned);
number!(i64, Signed64);
number!(u64, Unsigned64);
number!(usize, Size);
number!(f64, Float);

#[derive(Clone, Copy)]
pub(super) enum NativeValue<'a> {
    Text(&'a CStr),
    Signed(c_int),
    Unsigned(u32),
    Long(libc::c_long),
    ULong(libc::c_ulong),
    Quad(i64),
    UQuad(u64),
    Size(usize),
    Float(f64),
}

// Fields are private: native dispatch cannot be called with an unchecked format/type pair.
pub(super) struct Conversion<'a> {
    format: &'a CStr,
    value: NativeValue<'a>,
    precision: Option<c_int>,
}
impl Conversion<'_> {
    pub(super) fn parts(&self) -> (&CStr, NativeValue<'_>, Option<c_int>) {
        (self.format, self.value, self.precision)
    }
}

fn value<'a>(arg: Argument<'a>, length: &[u8], code: u8) -> Result<NativeValue<'a>, &'static str> {
    use Argument as A;
    use NativeValue as N;
    let signed = matches!(code, b'd' | b'i');
    let unsigned = b"uoxX".contains(&code);
    match arg {
        A::Signed(n)
            if (signed && matches!(length, b"" | b"h" | b"hh"))
                || (code == b'c' && length.is_empty()) =>
        {
            Ok(N::Signed(n))
        }
        A::Unsigned(n) if unsigned && matches!(length, b"" | b"h" | b"hh") => Ok(N::Unsigned(n)),
        A::Signed(n) if signed && length == b"l" && size_of::<libc::c_long>() == 4 => {
            Ok(N::Long(n.into()))
        }
        A::Unsigned(n) if unsigned && length == b"l" && size_of::<libc::c_ulong>() == 4 => {
            Ok(N::ULong(n.into()))
        }
        A::Signed64(n) if signed && length == b"l" && size_of::<libc::c_long>() == 8 => {
            Ok(N::Long(n as libc::c_long))
        }
        A::Unsigned64(n) if unsigned && length == b"l" && size_of::<libc::c_ulong>() == 8 => {
            Ok(N::ULong(n as libc::c_ulong))
        }
        A::Signed64(n) if signed && matches!(length, b"ll" | b"j") => Ok(N::Quad(n)),
        A::Unsigned64(n) if unsigned && matches!(length, b"ll" | b"j") => Ok(N::UQuad(n)),
        A::Size(n) if unsigned && length == b"z" => Ok(N::Size(n)),
        A::Float(n) if matches!(length, b"" | b"l") && b"eEfFgGaA".contains(&code) => {
            Ok(N::Float(n))
        }
        _ => Err("conversion does not match argument type"),
    }
}

struct Writer<'a> {
    output: &'a mut [u8],
    total: usize,
}
impl Writer<'_> {
    fn literal(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        let position = self.total.min(self.output.len().saturating_sub(1));
        let available = self.output.len().saturating_sub(position + 1);
        let count = available.min(bytes.len());
        self.output[position..position + count].copy_from_slice(&bytes[..count]);
        self.advance(bytes.len())
    }
    fn advance(&mut self, count: usize) -> Result<(), &'static str> {
        self.total = self
            .total
            .checked_add(count)
            .filter(|&n| n <= c_int::MAX as usize)
            .ok_or("formatted length overflow")?;
        if !self.output.is_empty() {
            let end = self.total.min(self.output.len() - 1);
            self.output[end] = 0;
        }
        Ok(())
    }
    fn conversion(&mut self, conversion: &Conversion<'_>) -> Result<bool, &'static str> {
        let position = self.total.min(self.output.len().saturating_sub(1));
        let count = super::printf_native::write(&mut self.output[position..], conversion);
        if count < 0 {
            return Ok(false);
        }
        self.advance(count as usize)?;
        Ok(true)
    }
}

/// snprintf's reported length and bounded writes, including embedded NUL output.
/// Unsupported conversions and mismatched arguments fail before reaching C.
fn write_inner(
    output: &mut [u8],
    format: &CStr,
    args: &[Argument<'_>],
) -> Result<c_int, &'static str> {
    let format = format.to_bytes();
    let mut writer = Writer { output, total: 0 };
    let mut input = 0;
    let mut argument = 0;
    writer.advance(0)?;
    while input < format.len() {
        let start = input;
        while input < format.len() && format[input] != b'%' {
            input += 1;
        }
        writer.literal(&format[start..input])?;
        if input == format.len() {
            break;
        }
        let start = input;
        input += 1;
        if format.get(input) == Some(&b'%') {
            writer.literal(b"%")?;
            input += 1;
            continue;
        }
        let flags_start = input;
        while format.get(input).is_some_and(|b| b"-+ #0'".contains(b)) {
            input += 1;
        }
        let flags = &format[flags_start..input];
        if format.get(input) == Some(&b'*') {
            return Err("dynamic width is unsupported");
        }
        let width = decimal(format, &mut input)?;
        let mut precision = None;
        let mut precision_limit = None;
        if format.get(input) == Some(&b'.') {
            input += 1;
            if format.get(input) == Some(&b'*') {
                let Some(Argument::Signed(n)) = args.get(argument) else {
                    return Err("precision requires int");
                };
                argument += 1;
                precision = Some(*n);
                precision_limit = usize::try_from(*n).ok();
                input += 1;
            } else {
                precision_limit = Some(decimal(format, &mut input)?);
            }
        }
        let length_start = input;
        while format.get(input).is_some_and(|b| b"hljztL".contains(b)) {
            input += 1;
        }
        let length = &format[length_start..input];
        let code = *format.get(input).ok_or("missing conversion")?;
        input += 1;
        let arg = *args.get(argument).ok_or("missing argument")?;
        argument += 1;
        let token = &format[start..input];
        if code == b's' {
            if !length.is_empty() {
                return Err("wide strings are unsupported");
            }
            let bytes = match arg {
                Argument::Text(text) => text.to_bytes(),
                Argument::Bytes(bytes) => bytes,
                _ => return Err("conversion does not match argument type"),
            };
            let limited = &bytes[..precision_limit.unwrap_or(bytes.len()).min(bytes.len())];
            let count = limited
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(limited.len());
            if flags.is_empty() && width == 0 {
                writer.literal(&limited[..count])?;
                continue;
            }
            // Query-only string lengths are independent of native padding bytes.
            if writer.output.is_empty() && flags.iter().all(|&b| b == b'-') {
                writer.advance(width.max(count))?;
                continue;
            }
            let owned;
            let text = match arg {
                Argument::Text(text) => text,
                _ => match CStr::from_bytes_until_nul(bytes) {
                    Ok(text) => text,
                    Err(_) => {
                        // A raw bounded field may lack NUL. This uncommon padded
                        // case needs owned termination before the foreign call.
                        let _pause = crate::mem::pause();
                        owned = CString::new(bytes).unwrap();
                        &owned
                    }
                },
            };
            let mut scratch = [0u8; 256];
            if token.len() >= scratch.len() {
                return Err("conversion is too long");
            }
            scratch[..token.len()].copy_from_slice(token);
            let format = CStr::from_bytes_with_nul(&scratch[..=token.len()]).unwrap();
            if !writer.conversion(&Conversion {
                format,
                value: NativeValue::Text(text),
                precision,
            })? {
                return Ok(-1);
            }
            continue;
        }
        let value = value(arg, length, code)?;
        let mut scratch = [0u8; 256];
        if token.len() >= scratch.len() {
            return Err("conversion is too long");
        }
        scratch[..token.len()].copy_from_slice(token);
        let format = CStr::from_bytes_with_nul(&scratch[..=token.len()]).unwrap();
        if !writer.conversion(&Conversion {
            format,
            value,
            precision,
        })? {
            return Ok(-1);
        }
    }
    Ok(writer.total as c_int)
}

fn decimal(format: &[u8], position: &mut usize) -> Result<usize, &'static str> {
    let mut n = 0usize;
    while let Some(byte @ b'0'..=b'9') = format.get(*position) {
        n = n
            .checked_mul(10)
            .and_then(|n| n.checked_add(usize::from(byte - b'0')))
            .filter(|&n| n <= c_int::MAX as usize)
            .ok_or("formatted length overflow")?;
        *position += 1;
    }
    Ok(n)
}

pub(super) fn write(
    output: &mut [u8],
    format: &CStr,
    args: &[Argument<'_>],
) -> Result<c_int, &'static str> {
    match write_inner(output, format, args) {
        Err("formatted length overflow") => Ok(super::cdf_native::read_error(libc::EOVERFLOW)),
        result => result,
    }
}

pub(super) fn render(format: &CStr, args: &[Argument<'_>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let Ok(len) = write(&mut [], format, args) else {
        return bytes;
    };
    if len >= 0 && bytes.try_reserve_exact(len as usize + 1).is_ok() {
        bytes.resize(len as usize + 1, 0);
        let written = write(&mut bytes, format, args).unwrap_or(-1);
        bytes.truncate(if written < 0 {
            0
        } else {
            (written as usize).min(len as usize)
        });
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_conversions_never_enter_native_varargs() {
        for (format, arg) in [
            (c"%n", Argument::Signed(0)),
            (c"%p", Argument::Size(0)),
            (c"%lld", Argument::Signed(1)),
            (c"%s", Argument::Signed(1)),
            (c"%ls", Argument::Text(c"text")),
            (c"%Lf", Argument::Float(1.0)),
            (c"%*s", Argument::Text(c"text")),
            (c"%.*s", Argument::Text(c"text")),
        ] {
            assert!(write(&mut [0; 32], format, &[arg]).is_err(), "{format:?}");
        }
    }
    #[test]
    fn bounded_text_and_reported_lengths_survive_precision_and_large_widths() {
        let mut bytes = [0u8; 12];
        assert_eq!(
            write(
                &mut bytes,
                c"[%.*s]",
                &[Argument::Signed(3), Argument::Bytes(b"ABCDEF")]
            ),
            Ok(5)
        );
        assert_eq!(&bytes[..6], b"[ABC]\0");
        assert_eq!(
            write(&mut bytes, c"%1025s", &[Argument::Bytes(b"x")]),
            Ok(1025)
        );
        assert_eq!(&bytes, b"           \0");
        assert_eq!(
            write(&mut [], c"%2147483648s", &[Argument::Bytes(b"x")]),
            Ok(-1)
        );
        assert_eq!(
            write(&mut [], c"%2147483647sX", &[Argument::Bytes(b"x")]),
            Ok(-1)
        );
    }
}
