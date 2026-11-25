//! Codec dispatch after Phar's registry capability checks.
//!
//! No PHP handlers are registered here. A missing compiled backend stays a
//! decoding failure or an explicit encoding error, including for Rust callers.

#[derive(Clone, Copy)]
pub(super) enum Codec {
    Gzip,
    Deflate,
    Bzip2,
}

pub(super) fn decompress(codec: Codec, data: &[u8]) -> Option<Vec<u8>> {
    let _ = data;
    match codec {
        #[cfg(feature = "ext-zlib")]
        Codec::Gzip => crate::builtins::zlib::gunzip_bytes(data),
        #[cfg(feature = "ext-zlib")]
        Codec::Deflate => crate::builtins::zlib::inflate_raw(data),
        #[cfg(feature = "ext-bz2")]
        Codec::Bzip2 => crate::builtins::bz2::bunzip_bytes(data),
        #[cfg(not(feature = "ext-zlib"))]
        Codec::Gzip | Codec::Deflate => None,
        #[cfg(not(feature = "ext-bz2"))]
        Codec::Bzip2 => None,
    }
}

pub(super) fn compress(codec: Codec, data: &[u8]) -> Result<Vec<u8>, String> {
    let _ = data;
    match codec {
        #[cfg(feature = "ext-zlib")]
        Codec::Gzip => Ok(crate::builtins::zlib::gzip_bytes(data)),
        #[cfg(feature = "ext-zlib")]
        Codec::Deflate => Ok(crate::builtins::zlib::deflate_raw(data)),
        #[cfg(feature = "ext-bz2")]
        Codec::Bzip2 => Ok(crate::builtins::bz2::bzip_bytes(data)),
        #[cfg(not(feature = "ext-zlib"))]
        Codec::Gzip | Codec::Deflate => Err("zlib extension is required for compression".into()),
        #[cfg(not(feature = "ext-bz2"))]
        Codec::Bzip2 => Err("bz2 extension is required for compression".into()),
    }
}
