//! Optional zstd, LZ4, LZF, Brotli and Snappy extensions.

#[cfg(feature = "ext-brotli")]
mod brotli;
#[cfg(feature = "ext-brotli")]
mod brotli_codec;
mod common;
#[cfg(feature = "ext-lz4")]
mod lz4;
#[cfg(feature = "ext-lzf")]
pub(crate) mod lzf;
#[cfg(feature = "ext-lzf")]
mod lzf_codec;
#[cfg(any(feature = "ext-zstd", feature = "ext-brotli"))]
pub(crate) mod output;
#[cfg(feature = "ext-snappy")]
mod snappy;
#[cfg(feature = "ext-snappy")]
mod snappy_codec;
#[cfg(any(feature = "ext-zstd", feature = "ext-brotli"))]
pub(crate) mod wrappers;
#[cfg(feature = "ext-zstd")]
mod zstd;

#[cfg(feature = "ext-snappy")]
pub(super) const SNAPPY: crate::extension::ExtensionDefinition = snappy::SNAPPY;
#[cfg(feature = "ext-zstd")]
pub(super) const ZSTD: crate::extension::ExtensionDefinition = zstd::ZSTD;
#[cfg(feature = "ext-lz4")]
pub(super) const LZ4: crate::extension::ExtensionDefinition = lz4::LZ4;
#[cfg(feature = "ext-lzf")]
pub(super) const LZF: crate::extension::ExtensionDefinition = lzf::LZF;
#[cfg(feature = "ext-brotli")]
pub(super) const BROTLI: crate::extension::ExtensionDefinition = brotli::BROTLI;

#[cfg(any(feature = "ext-zstd", feature = "ext-brotli"))]
pub(crate) use wrappers::{close_write, open as open_wrapper};
