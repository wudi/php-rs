//! Deflate parameters: everything `deflateInit2()` and `deflateSetHeader()` take,
//! plus the [`Profile`] that picks which zlib release's behaviour to reproduce.

use crate::profile::Profile;
use alloc::vec::Vec;

/// Compression level, zlib's `level` argument (0..=9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
#[allow(missing_docs)]
pub enum Level {
    L0 = 0,
    L1,
    L2,
    L3,
    L4,
    L5,
    L6,
    L7,
    L8,
    L9,
}

impl Level {
    /// `Z_DEFAULT_COMPRESSION`, which every zlib release maps to level 6.
    pub const DEFAULT: Level = Level::L6;
    /// Every level, 0 to 9.
    pub const ALL: [Level; 10] = [
        Level::L0,
        Level::L1,
        Level::L2,
        Level::L3,
        Level::L4,
        Level::L5,
        Level::L6,
        Level::L7,
        Level::L8,
        Level::L9,
    ];

    /// The level with number `n`, if `n <= 9`.
    pub const fn new(n: u8) -> Option<Level> {
        if n <= 9 {
            Some(Self::ALL[n as usize])
        } else {
            None
        }
    }

    /// The level number.
    pub const fn get(self) -> u8 {
        self as u8
    }
}

/// Compression strategy, zlib's `strategy` argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Strategy {
    /// `Z_DEFAULT_STRATEGY` (0)
    #[default]
    Default,
    /// `Z_FILTERED` (1)
    Filtered,
    /// `Z_HUFFMAN_ONLY` (2)
    HuffmanOnly,
    /// `Z_RLE` (3), zlib 1.2.1 and later
    Rle,
    /// `Z_FIXED` (4), zlib 1.2.3 and later
    Fixed,
}

impl Strategy {
    /// Every strategy.
    pub const ALL: [Strategy; 5] = [
        Strategy::Default,
        Strategy::Filtered,
        Strategy::HuffmanOnly,
        Strategy::Rle,
        Strategy::Fixed,
    ];

    /// zlib's integer value.
    pub const fn to_zlib(self) -> i32 {
        match self {
            Strategy::Default => 0,
            Strategy::Filtered => 1,
            Strategy::HuffmanOnly => 2,
            Strategy::Rle => 3,
            Strategy::Fixed => 4,
        }
    }

    /// From zlib's integer value.
    pub const fn from_zlib(v: i32) -> Option<Strategy> {
        match v {
            0 => Some(Strategy::Default),
            1 => Some(Strategy::Filtered),
            2 => Some(Strategy::HuffmanOnly),
            3 => Some(Strategy::Rle),
            4 => Some(Strategy::Fixed),
            _ => None,
        }
    }
}

/// Gzip header fields given to `deflateSetHeader()` (zlib 1.2.3 and later).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct GzFields {
    /// FTEXT
    pub text: bool,
    /// MTIME
    pub mtime: u32,
    /// OS byte
    pub os: u8,
    /// FEXTRA payload
    pub extra: Option<Vec<u8>>,
    /// FNAME, without the terminating NUL (zlib stops at the first NUL)
    pub name: Option<Vec<u8>>,
    /// FCOMMENT, without the terminating NUL (zlib stops at the first NUL)
    pub comment: Option<Vec<u8>>,
    /// FHCRC
    pub hcrc: bool,
}

/// The gzip header to write.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum GzHeader {
    /// What zlib writes when `deflateSetHeader()` is never called: 10 bytes, MTIME 0,
    /// XFL from the level and strategy, and the release's built-in OS byte. That
    /// byte (`OS_CODE`) is a compile-time constant of the platform zlib was built
    /// for; this variant uses the Unix value (3), or 255 for 1.2.1–1.2.2, which
    /// always wrote 255.
    #[default]
    ZlibDefault,
    /// As [`GzHeader::ZlibDefault`] but with an explicit `OS_CODE`.
    ZlibDefaultOs(u8),
    /// `deflateSetHeader()` with these fields.
    Custom(GzFields),
}

/// The wrapper around the deflate data.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Container {
    /// Raw deflate (`windowBits` negative).
    Raw,
    /// zlib wrapper, RFC 1950 (`windowBits` 8..15).
    #[default]
    Zlib,
    /// gzip wrapper, RFC 1952 (`windowBits` + 16, zlib 1.2.1 and later).
    Gzip(GzHeader),
}

impl Container {
    /// The container kind without header details.
    pub fn kind(&self) -> ContainerKind {
        match self {
            Container::Raw => ContainerKind::Raw,
            Container::Zlib => ContainerKind::Zlib,
            Container::Gzip(_) => ContainerKind::Gzip,
        }
    }
}

/// A container kind, for decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    /// raw deflate
    Raw,
    /// zlib (RFC 1950)
    Zlib,
    /// gzip (RFC 1952)
    Gzip,
}

/// A flush mode for [`crate::Encoder::flush`]. Block boundaries in zlib's output
/// depend on these, so each one reproduces the profile's release exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flush {
    /// `Z_NO_FLUSH`: just accept input.
    None,
    /// `Z_PARTIAL_FLUSH`
    Partial,
    /// `Z_SYNC_FLUSH`
    Sync,
    /// `Z_FULL_FLUSH`
    Full,
    /// `Z_BLOCK` (zlib 1.2.4 and later)
    Block,
    /// `Z_FINISH`
    Finish,
}

impl Flush {
    /// zlib's integer value.
    pub const fn to_zlib(self) -> i32 {
        match self {
            Flush::None => 0,
            Flush::Partial => 1,
            Flush::Sync => 2,
            Flush::Full => 3,
            Flush::Finish => 4,
            Flush::Block => 5,
        }
    }

    /// From zlib's integer value.
    pub const fn from_zlib(v: i32) -> Option<Flush> {
        match v {
            0 => Some(Flush::None),
            1 => Some(Flush::Partial),
            2 => Some(Flush::Sync),
            3 => Some(Flush::Full),
            4 => Some(Flush::Finish),
            5 => Some(Flush::Block),
            _ => None,
        }
    }
}

/// Everything that determines a deflate stream's bytes.
///
/// ```
/// use zlib_historic::{Level, Params, Profile, Strategy};
/// let p = Params::zlib(Level::L9)
///     .window(15)
///     .mem_level(8)
///     .strategy(Strategy::Default)
///     .profile(Profile::Stock);
/// assert_eq!(p.level_value(), Level::L9);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Params {
    pub(crate) container: Container,
    pub(crate) level: Level,
    pub(crate) window_bits: u8,
    pub(crate) mem_level: u8,
    pub(crate) strategy: Strategy,
    pub(crate) dictionary: Option<Vec<u8>>,
    pub(crate) profile: Profile,
}

impl Params {
    /// Parameters for `container` at `level`, with zlib's defaults otherwise
    /// (windowBits 15, memLevel 8, default strategy, no dictionary, [`Profile::Stock`]).
    pub fn new(container: Container, level: Level) -> Self {
        Params {
            container,
            level,
            window_bits: 15,
            mem_level: 8,
            strategy: Strategy::Default,
            dictionary: None,
            profile: Profile::Stock,
        }
    }

    /// zlib container (`compress2()`-style).
    pub fn zlib(level: Level) -> Self {
        Self::new(Container::Zlib, level)
    }

    /// Raw deflate.
    pub fn raw(level: Level) -> Self {
        Self::new(Container::Raw, level)
    }

    /// gzip container with zlib's default header.
    pub fn gzip(level: Level) -> Self {
        Self::new(Container::Gzip(GzHeader::ZlibDefault), level)
    }

    /// Set the container.
    #[must_use]
    pub fn container(mut self, c: Container) -> Self {
        self.container = c;
        self
    }

    /// Set the level.
    #[must_use]
    pub fn level(mut self, l: Level) -> Self {
        self.level = l;
        self
    }

    /// Set windowBits (8..=15, without the gzip `+16` or raw sign; the container
    /// supplies those). Checked against the profile when encoding starts.
    #[must_use]
    pub fn window(mut self, bits: u8) -> Self {
        self.window_bits = bits;
        self
    }

    /// Set memLevel (1..=9).
    #[must_use]
    pub fn mem_level(mut self, m: u8) -> Self {
        self.mem_level = m;
        self
    }

    /// Set the strategy.
    #[must_use]
    pub fn strategy(mut self, s: Strategy) -> Self {
        self.strategy = s;
        self
    }

    /// Set a preset dictionary (`deflateSetDictionary()` right after init).
    #[must_use]
    pub fn dictionary(mut self, dict: &[u8]) -> Self {
        self.dictionary = Some(dict.to_vec());
        self
    }

    /// Remove the dictionary.
    #[must_use]
    pub fn no_dictionary(mut self) -> Self {
        self.dictionary = None;
        self
    }

    /// Set the behaviour profile.
    #[must_use]
    pub fn profile(mut self, p: Profile) -> Self {
        self.profile = p;
        self
    }

    /// The container.
    pub fn container_value(&self) -> &Container {
        &self.container
    }
    /// The level.
    pub fn level_value(&self) -> Level {
        self.level
    }
    /// windowBits (8..=15).
    pub fn window_value(&self) -> u8 {
        self.window_bits
    }
    /// memLevel.
    pub fn mem_level_value(&self) -> u8 {
        self.mem_level
    }
    /// The strategy.
    pub fn strategy_value(&self) -> Strategy {
        self.strategy
    }
    /// The preset dictionary.
    pub fn dictionary_value(&self) -> Option<&[u8]> {
        self.dictionary.as_deref()
    }
    /// The profile.
    pub fn profile_value(&self) -> Profile {
        self.profile
    }

    /// zlib's `windowBits` argument for this container (negative for raw, +16 for gzip).
    pub fn zlib_window_bits(&self) -> i32 {
        let w = i32::from(self.window_bits);
        match self.container {
            Container::Raw => -w,
            Container::Zlib => w,
            Container::Gzip(_) => w + 16,
        }
    }
}
