//! Rust deflate encoder adapted for php-rs. See README.md and LICENSE.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

pub mod checksum;
mod container;
mod encoder;
pub mod engine;
mod error;
mod io;
mod params;
pub mod profile;

pub use encoder::Encoder;
pub use error::Error;
pub use io::EncoderWriter;
pub use params::{Container, ContainerKind, Flush, GzFields, GzHeader, Level, Params, Strategy};
pub use profile::{Era, Profile, ZlibVersion};

use alloc::vec::Vec;

/// Deflate `data` in one call, exactly as the profile's zlib release would with
/// `deflateInit2()` (plus `deflateSetDictionary()` if a dictionary is set) and a
/// single `deflate(Z_FINISH)`, which is what `compress2()` does.
pub fn deflate(data: &[u8], params: &Params) -> Result<Vec<u8>, Error> {
    let mut e = Encoder::start(params.clone(), true, None)?;
    e.deflate(data, Flush::Finish)?;
    Ok(e.take_output())
}
