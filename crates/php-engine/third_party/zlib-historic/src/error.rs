//! Typed errors.

use core::fmt;

/// Why a deflate operation was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// The parameters are outside what the profile's zlib release accepts
    /// (that release's `deflateInit2()` would return `Z_STREAM_ERROR`).
    InvalidParams(&'static str),
    /// The profile's zlib release has no such feature (for example `Z_RLE` before
    /// 1.2.1, `Z_BLOCK` before 1.2.4, gzip before 1.2.1).
    NotInRelease(&'static str),
    /// The profile's zlib release has undefined behaviour here (it crashes or reads
    /// uninitialised memory), so there are no reference bytes to reproduce.
    UndefinedInRelease(&'static str),
    /// The call is out of order for zlib (`Z_STREAM_ERROR`), e.g. a dictionary
    /// after data on a zlib stream, or a custom gzip header after the first write.
    Sequence(&'static str),
    /// The stream is already finished.
    Finished,
    /// The configured deflate engine cannot reproduce this profile and parameter
    /// combination yet.
    EngineUnsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidParams(w) => write!(f, "invalid parameters: {w}"),
            Error::NotInRelease(w) => write!(f, "not available in this zlib release: {w}"),
            Error::UndefinedInRelease(w) => {
                write!(f, "undefined behaviour in this zlib release: {w}")
            }
            Error::Sequence(w) => write!(f, "call out of sequence: {w}"),
            Error::Finished => f.write_str("stream already finished"),
            Error::EngineUnsupported(w) => write!(f, "deflate engine cannot reproduce this: {w}"),
        }
    }
}

impl std::error::Error for Error {}
