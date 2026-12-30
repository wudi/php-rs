//! The raw-deflate engine interface.
//!
//! An engine produces the deflate data only. Everything around it that differs
//! between zlib releases but is not deflate itself (parameter validation, zlib
//! and gzip framing, checksums, call-order rules) lives in [`crate::Encoder`],
//! so any engine that reproduces a release's deflate data reproduces the whole
//! stream.
//!
//! The engine is pluggable ([`Encoder::with_engine`](crate::Encoder::with_engine));
//! [`default_engine`] picks the built-in one for a configuration.

use crate::error::Error;
use crate::params::{ContainerKind, Flush, Level, Strategy};
use crate::profile::Era;
use alloc::boxed::Box;
use alloc::vec::Vec;

mod core;

/// What an engine is asked to reproduce. All values are already validated for
/// the release class and normalised the way that release normalises them (for
/// example windowBits 8 becomes 9 from zlib 1.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EngineConfig {
    /// behaviour class to reproduce
    pub era: Era,
    /// container the stream is framed in (some releases behave differently per wrapper)
    pub container: ContainerKind,
    /// initial level
    pub level: Level,
    /// effective windowBits (9..=15, or 8 for releases that honour it)
    pub window_bits: u8,
    /// memLevel
    pub mem_level: u8,
    /// initial strategy
    pub strategy: Strategy,
    /// A preset dictionary is set (dictionary handling differs between releases).
    pub dictionary: bool,
    /// The session is a single `deflate(Z_FINISH)` call (after an optional
    /// dictionary). Engines may support more releases for this shape.
    pub one_shot: bool,
}

/// The `deflate()` call `deflateParams()` makes before it changes the
/// parameters, as the release's call-order rules decide it (the encoder works
/// this out; the engine only carries it out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamsFlush {
    /// No flush: the compression function and strategy are unchanged, or the
    /// stream has no data yet.
    None,
    /// The release calls `deflate(flush)`, but that call is a no-op
    /// (`Z_BUF_ERROR`: no input and a flush no stronger than the last one).
    Skipped(Flush),
    /// The release calls `deflate(flush)` with no input and it runs.
    Run(Flush),
}

/// A raw-deflate engine: zlib's `deflate_state` machinery without the wrapper.
pub trait RawDeflate {
    /// `deflateSetDictionary()`.
    fn set_dictionary(&mut self, dictionary: &[u8]) -> Result<(), Error>;
    /// `deflateParams()`: carry out `flush` (any deflate data it emits goes to
    /// `out`), then change the parameters. Returns `false` when the release
    /// returns `Z_BUF_ERROR` before changing them (zlib 1.2.12+, data still
    /// buffered).
    fn params(
        &mut self,
        level: Level,
        strategy: Strategy,
        flush: ParamsFlush,
        out: &mut Vec<u8>,
    ) -> Result<bool, Error>;
    /// One `deflate()` call with `input` and an unbounded output buffer. For
    /// [`Flush::Finish`] the data must end with the final block, byte-aligned.
    fn deflate(&mut self, input: &[u8], flush: Flush, out: &mut Vec<u8>) -> Result<(), Error>;
}

/// The built-in engine for `cfg`, or why there is none.
pub fn default_engine(cfg: &EngineConfig) -> Result<Box<dyn RawDeflate>, Error> {
    buffered_engine(cfg, |_| usize::MAX)
}

/// Deflate with a bounded first output buffer. Subsequent buffers must
/// be smaller than the minimum direct-copy block (as in PHP and gzwrite).
pub fn buffered_engine(
    cfg: &EngineConfig,
    output_size: fn(usize) -> usize,
) -> Result<Box<dyn RawDeflate>, Error> {
    if core::supports(cfg) {
        return Ok(Box::new(core::Core::new(cfg, output_size)));
    }
    Err(Error::EngineUnsupported(
        "the built-in engine does not reproduce this release class and configuration yet",
    ))
}

/// Whether the built-in engine supports `cfg` (without building it).
pub fn default_engine_supports(cfg: &EngineConfig) -> bool {
    core::supports(cfg)
}
