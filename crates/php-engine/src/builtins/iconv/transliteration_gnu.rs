//! Locale-sensitive encoding for iconv's single-byte code pages on glibc.

use std::ffi::CString;
use std::io;
use std::ptr;

struct Converter(libc::iconv_t);

impl Drop for Converter {
    fn drop(&mut self) {
        // SAFETY: this descriptor was opened by encode and is owned here.
        unsafe { libc::iconv_close(self.0) };
    }
}

/// The portable decoder has already processed the source encoding and any
/// illegal source bytes. Use glibc only for the locale-sensitive output step.
pub(super) fn encode(target: &str, cps: &[u32], ignore: bool) -> Option<(Vec<u8>, usize)> {
    let target = CString::new(format!("{target}//TRANSLIT")).ok()?;
    // Keep the input aligned for a converter reading four-byte code points.
    let input: Vec<u32> = cps.iter().map(|&point| point.to_le()).collect();
    let mut input_left = std::mem::size_of_val(input.as_slice());
    let mut output = vec![0; cps.len().max(16)];
    let mut written = 0;

    // Both opening and running the converter can read the process locale.
    let _locale = crate::builtins::locale::locale_lock();
    // SAFETY: both names are live NUL-terminated strings.
    let descriptor = unsafe { libc::iconv_open(target.as_ptr(), c"UTF-32LE".as_ptr()) };
    if descriptor as usize == usize::MAX {
        return None;
    }
    let converter = Converter(descriptor);
    loop {
        let flushing = input_left == 0;
        let mut incoming = input[input.len() - input_left / size_of::<u32>()..]
            .as_ptr()
            .cast_mut()
            .cast();
        let available = output.len() - written;
        let mut outgoing = output[written..].as_mut_ptr().cast();
        let mut output_left = available;
        // SAFETY: the descriptor is live and private to this call. The input
        // and output buffers are disjoint and valid for their remaining byte
        // counts. iconv reads the input and advances the local cursors.
        let converted = unsafe {
            libc::iconv(
                converter.0,
                if flushing {
                    ptr::null_mut()
                } else {
                    &mut incoming
                },
                if flushing {
                    ptr::null_mut()
                } else {
                    &mut input_left
                },
                &mut outgoing,
                &mut output_left,
            )
        };
        written += available - output_left;
        if converted != usize::MAX {
            if flushing {
                output.truncate(written);
                return Some((output, 0));
            }
            continue;
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::E2BIG) => output.resize(output.len().checked_mul(2)?, 0),
            Some(libc::EILSEQ) if ignore && input_left >= size_of::<u32>() => {
                // UTF-32LE represents each input unit with four bytes.
                input_left -= size_of::<u32>();
            }
            Some(libc::EILSEQ) => return Some((Vec::new(), 1)),
            _ => return None,
        }
    }
}
