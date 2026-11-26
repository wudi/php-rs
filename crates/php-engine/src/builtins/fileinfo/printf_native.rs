//! Genuine snprintf ABI. Only the sealed validated conversion can enter this adapter.
#![deny(unsafe_code)]
use super::printf::{Conversion, NativeValue};
use std::ffi::c_int;

#[allow(unsafe_code)]
pub(super) fn write(output: &mut [u8], conversion: &Conversion<'_>) -> c_int {
    let (format, value, precision) = conversion.parts();
    macro_rules! call {
        ($value:expr) => {{
            if let Some(precision) = precision {
                unsafe {
                    libc::snprintf(
                        output.as_mut_ptr().cast(),
                        output.len(),
                        format.as_ptr(),
                        precision,
                        $value,
                    )
                }
            } else {
                unsafe {
                    libc::snprintf(
                        output.as_mut_ptr().cast(),
                        output.len(),
                        format.as_ptr(),
                        $value,
                    )
                }
            }
        }};
    }
    match value {
        NativeValue::Text(value) => call!(value.as_ptr()),
        NativeValue::Signed(value) => call!(value),
        NativeValue::Unsigned(value) => call!(value),
        NativeValue::Long(value) => call!(value),
        NativeValue::ULong(value) => call!(value),
        NativeValue::Quad(value) => call!(value),
        NativeValue::UQuad(value) => call!(value),
        NativeValue::Size(value) => call!(value),
        NativeValue::Float(value) => call!(value),
    }
}

#[cfg(test)]
mod tests {
    use super::super::printf::{self, Argument as A};
    use std::ffi::{CStr, c_int};

    // This oracle uses concrete, matched C argument types; production code can
    // only enter the adapter through printf::Conversion's private constructor.
    #[test]
    #[allow(unsafe_code)]
    fn typed_composition_matches_snprintf_bytes_lengths_and_truncation() {
        let _locale = super::super::super::locale::locale_lock();
        macro_rules! compare {
            ($format:expr, [$($typed:expr),* $(,)?], $($native:expr),* $(,)?) => {{
                let format: &CStr = $format;
                for size in [0, 1, 2, 7, 19, 128] {
                    let mut expected = vec![0xabu8; size];
                    let mut actual = expected.clone();
                    let count = unsafe { libc::snprintf(expected.as_mut_ptr().cast(), expected.len(), format.as_ptr(), $($native),*) };
                    assert_eq!(printf::write(&mut actual, format, &[$($typed),*]), Ok(count), "{format:?}, size {size}");
                    assert_eq!(actual, expected, "{format:?}, size {size}");
                }
            }};
        }
        compare!(c"", [],);
        compare!(c"literal%%", [],);
        compare!(
            c"[%s] %d/%#llx/%.*s",
            [
                A::Text(c"a\xffb"),
                A::Signed(-7),
                A::Unsigned64(u64::MAX),
                A::Signed(3),
                A::Bytes(b"raw")
            ],
            c"a\xffb".as_ptr(),
            -7 as c_int,
            u64::MAX,
            3 as c_int,
            b"raw".as_ptr()
        );
        compare!(
            c"[%08.3s][%-8.2s][%.*s]%%",
            [
                A::Text(c"a\xffbc"),
                A::Text(c"a\xffbc"),
                A::Signed(-1),
                A::Text(c"end")
            ],
            c"a\xffbc".as_ptr(),
            c"a\xffbc".as_ptr(),
            -1 as c_int,
            c"end".as_ptr()
        );
        for flags in ["+", " ", "#", "0", "'", "-0", "+0", "-#"] {
            let spec = std::ffi::CString::new(format!("[%{flags}8.3s]")).unwrap();
            compare!(
                spec.as_c_str(),
                [A::Text(c"ab\xffcd")],
                c"ab\xffcd".as_ptr()
            );
        }
        compare!(
            c"%c%hhd/%hd/%d/%lld",
            [
                A::Signed(0),
                A::Signed(-129),
                A::Signed(-32769),
                A::Signed(i32::MIN),
                A::Signed64(i64::MIN)
            ],
            0 as c_int,
            -129 as c_int,
            -32769 as c_int,
            i32::MIN,
            i64::MIN
        );
        compare!(
            c"%hhu/%hu/%u/%llu/%zu/%lu",
            [
                A::Unsigned(256),
                A::Unsigned(65536),
                A::Unsigned(u32::MAX),
                A::Unsigned64(u64::MAX),
                A::Size(17),
                A::from(19 as libc::c_ulong)
            ],
            256 as u32,
            65536 as u32,
            u32::MAX,
            u64::MAX,
            17 as usize,
            19 as libc::c_ulong
        );
        compare!(
            c"%a/%A/%.20g/%+012.3f",
            [
                A::Float(-2.5),
                A::Float(f64::INFINITY),
                A::Float(1e300),
                A::Float(-0.0)
            ],
            -2.5f64,
            f64::INFINITY,
            1e300f64,
            -0.0f64
        );
    }
}
