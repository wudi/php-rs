//! The push-based encoder: zlib's `deflateInit2()` / `deflate()` / `deflateParams()`
//! session, reproduced per release class.
//!
//! Parameter validation, call-order rules, zlib and gzip framing and checksums are
//! ported from each release's deflate.c (see [`crate::container`] for the framing
//! rules); the deflate data comes from a [`RawDeflate`] engine.

use crate::checksum::{adler32, adler32_update, crc32_update};
use crate::container;
use crate::engine::{default_engine, EngineConfig, ParamsFlush, RawDeflate};
use crate::error::Error;
use crate::params::{Container, Flush, GzHeader, Level, Params, Strategy};
use crate::profile::Era;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Check `params` against the profile's release and normalise them the way that
/// release does. Returns the engine configuration.
pub(crate) fn validate(p: &Params, one_shot: bool) -> Result<EngineConfig, Error> {
    let era = p.profile.era();
    if !(1..=9).contains(&p.mem_level) {
        return Err(Error::InvalidParams("memLevel must be 1..=9"));
    }
    if !(8..=15).contains(&p.window_bits) {
        return Err(Error::InvalidParams("windowBits must be 8..=15"));
    }
    match p.strategy {
        Strategy::Rle if !era.has_rle() => return Err(Error::NotInRelease("Z_RLE (zlib 1.2.1+)")),
        Strategy::Fixed if !era.has_fixed() => {
            return Err(Error::NotInRelease("Z_FIXED (zlib 1.2.3+)"))
        }
        _ => {}
    }
    if let Container::Gzip(h) = &p.container {
        if !era.has_gzip() {
            return Err(Error::NotInRelease("gzip container (zlib 1.2.1+)"));
        }
        if matches!(h, GzHeader::Custom(_)) && !era.has_gzip_header() {
            return Err(Error::NotInRelease("deflateSetHeader() (zlib 1.2.3+)"));
        }
    }
    let mut w = p.window_bits;
    if w == 8 {
        if era <= Era::E1_1_1 {
            return Err(Error::UndefinedInRelease(
                "windowBits 8 (zlib up to 1.1.3 misbehaves; 1.1.4 rejects it)",
            ));
        } else if era <= Era::E1_2_0 {
            return Err(Error::InvalidParams(
                "windowBits 8 (rejected by zlib 1.1.4–1.2.0)",
            ));
        } else if era >= Era::E1_2_9 && p.container != Container::Zlib {
            return Err(Error::InvalidParams(
                "windowBits 8 is zlib-wrapper only from zlib 1.2.9",
            ));
        }
        w = 9;
    }
    if p.level == Level::L0
        && p.strategy == Strategy::Rle
        && (Era::E1_2_4..=Era::E1_2_8).contains(&era)
    {
        return Err(Error::UndefinedInRelease(
            "level 0 with Z_RLE (crashes zlib 1.2.4–1.2.8)",
        ));
    }
    if let Some(d) = &p.dictionary {
        let _ = d;
        match p.container {
            Container::Gzip(_) => {
                return Err(Error::Sequence("no preset dictionary on gzip streams"))
            }
            Container::Raw if era <= Era::E1_1_4 => {
                return Err(Error::NotInRelease(
                    "preset dictionary on raw streams (zlib 1.2.0+)",
                ))
            }
            _ => {}
        }
    }
    Ok(EngineConfig {
        era,
        container: p.container.kind(),
        level: p.level,
        window_bits: w,
        mem_level: p.mem_level,
        strategy: p.strategy,
        dictionary: p.dictionary.is_some(),
        one_shot,
    })
}

/// Minimum dictionary length that makes zlib set FDICT: shorter dictionaries were
/// ignored before zlib 1.2.6.
fn fdict_min(era: Era) -> usize {
    if era <= Era::E1_2_4 {
        3
    } else {
        1
    }
}

/// A deflate session that reproduces one zlib release class byte for byte.
///
/// Every call maps to one zlib call with an unbounded output buffer:
/// [`Encoder::deflate`] is `deflate(flush)` over the given input,
/// [`Encoder::write`] is `deflate(Z_NO_FLUSH)`, [`Encoder::flush`] is
/// `deflate(flush)` with no input and [`Encoder::params`] is `deflateParams()`.
/// The split of input across calls can change zlib's block layout, so it is
/// reproduced exactly as given.
pub struct Encoder {
    cfg: EngineConfig,
    container: Container,
    engine: Box<dyn RawDeflate>,
    level: Level,
    strategy: Strategy,
    dict_adler: Option<u32>,
    started: bool,
    finished: bool,
    adler: u32,
    crc: u32,
    total_in: u64,
    /// zlib's `s->last_flush` (zlib value; -2 is 1.2.12's "never called")
    last_flush: i32,
    out: Vec<u8>,
}

/// zlib's flush ordering for the "nothing to do" check: `RANK()` from 1.2.6
/// (where `Z_BLOCK` ranks between none and partial), the raw value before.
fn rank(era: Era, f: i32) -> i32 {
    if era >= Era::E1_2_6 {
        f * 2 - if f > 4 { 9 } else { 0 }
    } else {
        f
    }
}

/// zlib's `configuration_table[level].func`: stored, fast or slow.
fn func_of(level: Level) -> u8 {
    match level.get() {
        0 => 0,
        1..=3 => 1,
        _ => 2,
    }
}

impl core::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Encoder")
            .field("cfg", &self.cfg)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// Start a session with the built-in engine.
    pub fn new(params: Params) -> Result<Self, Error> {
        Self::start(params, false, None)
    }

    /// Start a session with your own engine (for example one under test).
    pub fn with_engine(params: Params, engine: Box<dyn RawDeflate>) -> Result<Self, Error> {
        Self::start(params, false, Some(engine))
    }

    /// Start a session whose engine is built by `make` from the validated
    /// configuration (for engines under test). `one_shot` promises a single
    /// `deflate(Z_FINISH)` call.
    pub fn with_engine_from(
        params: Params,
        one_shot: bool,
        make: impl FnOnce(&EngineConfig) -> Result<Box<dyn RawDeflate>, Error>,
    ) -> Result<Self, Error> {
        let cfg = validate(&params, one_shot)?;
        let engine = make(&cfg)?;
        Self::start(params, one_shot, Some(engine))
    }

    /// Start a session that will be a single `deflate(Z_FINISH)` call; engines may
    /// support more release classes for that shape. Used by [`crate::deflate`] and
    /// test harnesses.
    pub fn new_one_shot(params: Params) -> Result<Self, Error> {
        Self::start(params, true, None)
    }

    pub(crate) fn start(
        params: Params,
        one_shot: bool,
        engine: Option<Box<dyn RawDeflate>>,
    ) -> Result<Self, Error> {
        let cfg = validate(&params, one_shot)?;
        let mut engine = match engine {
            Some(e) => e,
            None => default_engine(&cfg)?,
        };
        let mut dict_adler = None;
        if let Some(d) = &params.dictionary {
            engine.set_dictionary(d)?;
            if params.container == Container::Zlib && d.len() >= fdict_min(cfg.era) {
                dict_adler = Some(adler32(d));
            }
        }
        Ok(Encoder {
            cfg,
            container: params.container,
            engine,
            level: params.level,
            strategy: params.strategy,
            dict_adler,
            started: false,
            finished: false,
            adler: 1,
            crc: 0,
            total_in: 0,
            last_flush: if cfg.era >= Era::E1_2_12 { -2 } else { 0 },
            out: Vec::new(),
        })
    }

    /// The validated configuration (effective windowBits etc.).
    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    /// One `deflate(flush)` call over `input`.
    pub fn deflate(&mut self, input: &[u8], flush: Flush) -> Result<(), Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        if flush == Flush::Block && !self.cfg.era.has_block_flush() {
            return Err(Error::NotInRelease("Z_BLOCK (zlib 1.2.4+)"));
        }
        // zlib: with no input, a flush no stronger than the previous one is a no-op
        // (Z_BUF_ERROR) and emits nothing
        let old = self.last_flush;
        self.last_flush = flush.to_zlib();
        let noop = input.is_empty()
            && flush != Flush::Finish
            && rank(self.cfg.era, flush.to_zlib()) <= rank(self.cfg.era, old);
        if !self.started && !(noop && self.cfg.era >= Era::E1_2_9) {
            let h = container::header(
                self.cfg.era,
                &self.container,
                self.cfg.window_bits,
                self.level.get(),
                self.strategy,
                self.dict_adler,
            );
            self.out.extend_from_slice(&h);
            self.started = true;
        }
        if noop {
            return Ok(());
        }
        self.engine.deflate(input, flush, &mut self.out)?;
        self.adler = adler32_update(self.adler, input);
        if matches!(self.container, Container::Gzip(_)) {
            self.crc = crc32_update(self.crc, input);
        }
        self.total_in += input.len() as u64;
        if flush == Flush::Finish {
            let t = container::trailer(&self.container, self.adler, self.crc, self.total_in);
            self.out.extend_from_slice(&t);
            self.finished = true;
        }
        Ok(())
    }

    /// `deflate(Z_NO_FLUSH)` over `input`.
    pub fn write(&mut self, input: &[u8]) -> Result<(), Error> {
        self.deflate(input, Flush::None)
    }

    /// `deflate(flush)` with no new input.
    pub fn flush(&mut self, flush: Flush) -> Result<(), Error> {
        self.deflate(&[], flush)
    }

    /// `deflateParams(level, strategy)`.
    pub fn params(&mut self, level: Level, strategy: Strategy) -> Result<(), Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        match strategy {
            Strategy::Rle if !self.cfg.era.has_rle() => {
                return Err(Error::NotInRelease("Z_RLE (zlib 1.2.1+)"))
            }
            Strategy::Fixed if !self.cfg.era.has_fixed() => {
                return Err(Error::NotInRelease("Z_FIXED (zlib 1.2.3+)"))
            }
            _ => {}
        }
        // deflateParams() runs deflate(Z_PARTIAL_FLUSH) (Z_BLOCK from 1.2.4) when the
        // compression function changes (or, from 1.2.4, the strategy) on a stream
        // that already has data; that call updates last_flush, and with no input
        // it is a no-op when the last flush was at least as strong
        let era = self.cfg.era;
        let changed = func_of(level) != func_of(self.level)
            || (era >= Era::E1_2_4 && strategy != self.strategy);
        let has_data = if era >= Era::E1_2_12 {
            self.last_flush != -2
        } else {
            self.total_in != 0
        };
        let flush = if changed && has_data {
            let f = if era >= Era::E1_2_4 {
                Flush::Block
            } else {
                Flush::Partial
            };
            let old = self.last_flush;
            self.last_flush = f.to_zlib();
            if rank(era, f.to_zlib()) <= rank(era, old) {
                ParamsFlush::Skipped(f)
            } else {
                ParamsFlush::Run(f)
            }
        } else {
            ParamsFlush::None
        };
        if !self.engine.params(level, strategy, flush, &mut self.out)? {
            return Ok(());
        }
        self.level = level;
        self.strategy = strategy;
        Ok(())
    }

    /// `deflate(Z_FINISH)` with no new input, then hand back all remaining output.
    pub fn finish(&mut self) -> Result<Vec<u8>, Error> {
        self.deflate(&[], Flush::Finish)?;
        Ok(self.take_output())
    }

    /// Whether `Z_FINISH` has completed.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Output produced so far and not yet taken.
    pub fn output(&self) -> &[u8] {
        &self.out
    }

    /// Take the output produced so far.
    pub fn take_output(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.out)
    }

    /// Total input bytes accepted.
    pub fn total_in(&self) -> u64 {
        self.total_in
    }
}
