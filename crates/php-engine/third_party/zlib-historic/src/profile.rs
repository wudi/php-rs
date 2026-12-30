//! Behaviour profiles: which zlib release's deflate output to reproduce.
//!
//! The 32 upstream zlib releases from 1.0.1 to 1.4 fall into 17 behaviour
//! classes. Releases in one class give the same bytes and return codes for every
//! script the oracle gate generates (all levels, strategies, memLevels,
//! windowBits, containers, dictionaries, `deflateParams()` changes and flush
//! sequences). The classes were measured, not assumed: `zh-classes` in the gate
//! crate runs the same random sessions through every release and groups the
//! releases whose outcomes are identical.
//!
//! For the common shape — one `deflate(Z_FINISH)` call, levels 1..9,
//! windowBits 15, memLevel 8, default strategy, zlib wrapper — the classes
//! collapse to four: 1.0.1–1.0.9, 1.1.0, 1.1.1–1.2.0 and 1.2.1–1.4. The last two
//! differ only in the zlib header's FLEVEL bits for levels 2 and 5; their
//! deflate data is identical. That is why [`Profile::Stock`] covers almost every
//! stream made by zlib 1.1.1 or later, and [`Profile::Legacy1_0`] the rest.

use core::fmt;
use core::str::FromStr;

/// An upstream zlib release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum ZlibVersion {
    V1_0_1,
    V1_0_2,
    V1_0_4,
    V1_0_5,
    V1_0_6,
    V1_0_7,
    V1_0_8,
    V1_0_9,
    V1_1_0,
    V1_1_1,
    V1_1_2,
    V1_1_3,
    V1_1_4,
    V1_2_0,
    V1_2_1,
    V1_2_2,
    V1_2_3,
    V1_2_4,
    V1_2_5,
    V1_2_5_1,
    V1_2_6,
    V1_2_7,
    V1_2_8,
    V1_2_9,
    V1_2_10,
    V1_2_11,
    V1_2_12,
    V1_2_13,
    V1_3,
    V1_3_1,
    V1_3_2,
    V1_4,
}

impl ZlibVersion {
    /// Every modelled release, oldest first.
    pub const ALL: [ZlibVersion; 32] = {
        use ZlibVersion::*;
        [
            V1_0_1, V1_0_2, V1_0_4, V1_0_5, V1_0_6, V1_0_7, V1_0_8, V1_0_9, V1_1_0, V1_1_1, V1_1_2,
            V1_1_3, V1_1_4, V1_2_0, V1_2_1, V1_2_2, V1_2_3, V1_2_4, V1_2_5, V1_2_5_1, V1_2_6,
            V1_2_7, V1_2_8, V1_2_9, V1_2_10, V1_2_11, V1_2_12, V1_2_13, V1_3, V1_3_1, V1_3_2, V1_4,
        ]
    };

    /// The release string, e.g. `"1.2.3"`.
    pub const fn as_str(self) -> &'static str {
        use ZlibVersion::*;
        match self {
            V1_0_1 => "1.0.1",
            V1_0_2 => "1.0.2",
            V1_0_4 => "1.0.4",
            V1_0_5 => "1.0.5",
            V1_0_6 => "1.0.6",
            V1_0_7 => "1.0.7",
            V1_0_8 => "1.0.8",
            V1_0_9 => "1.0.9",
            V1_1_0 => "1.1.0",
            V1_1_1 => "1.1.1",
            V1_1_2 => "1.1.2",
            V1_1_3 => "1.1.3",
            V1_1_4 => "1.1.4",
            V1_2_0 => "1.2.0",
            V1_2_1 => "1.2.1",
            V1_2_2 => "1.2.2",
            V1_2_3 => "1.2.3",
            V1_2_4 => "1.2.4",
            V1_2_5 => "1.2.5",
            V1_2_5_1 => "1.2.5.1",
            V1_2_6 => "1.2.6",
            V1_2_7 => "1.2.7",
            V1_2_8 => "1.2.8",
            V1_2_9 => "1.2.9",
            V1_2_10 => "1.2.10",
            V1_2_11 => "1.2.11",
            V1_2_12 => "1.2.12",
            V1_2_13 => "1.2.13",
            V1_3 => "1.3",
            V1_3_1 => "1.3.1",
            V1_3_2 => "1.3.2",
            V1_4 => "1.4",
        }
    }

    /// The behaviour class of this release.
    pub const fn era(self) -> Era {
        use ZlibVersion::*;
        match self {
            V1_0_1 | V1_0_2 => Era::E1_0_1,
            V1_0_4 | V1_0_5 => Era::E1_0_4,
            V1_0_6 | V1_0_7 | V1_0_8 | V1_0_9 => Era::E1_0_6,
            V1_1_0 => Era::E1_1_0,
            V1_1_1 | V1_1_2 | V1_1_3 => Era::E1_1_1,
            V1_1_4 => Era::E1_1_4,
            V1_2_0 => Era::E1_2_0,
            V1_2_1 | V1_2_2 => Era::E1_2_1,
            V1_2_3 => Era::E1_2_3,
            V1_2_4 | V1_2_5 | V1_2_5_1 => Era::E1_2_4,
            V1_2_6 | V1_2_7 => Era::E1_2_6,
            V1_2_8 => Era::E1_2_8,
            V1_2_9 => Era::E1_2_9,
            V1_2_10 => Era::E1_2_10,
            V1_2_11 => Era::E1_2_11,
            V1_2_12 => Era::E1_2_12,
            V1_2_13 | V1_3 | V1_3_1 | V1_3_2 | V1_4 => Era::E1_2_13,
        }
    }
}

impl fmt::Display for ZlibVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error from parsing a release string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownVersion;

impl fmt::Display for UnknownVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a modelled zlib release")
    }
}

impl FromStr for ZlibVersion {
    type Err = UnknownVersion;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ZlibVersion::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or(UnknownVersion)
    }
}

/// A behaviour class: a run of consecutive releases with identical deflate
/// behaviour. Named after its first release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Era {
    /// 1.0.1–1.0.2
    E1_0_1,
    /// 1.0.4–1.0.5
    E1_0_4,
    /// 1.0.6–1.0.9
    E1_0_6,
    /// 1.1.0
    E1_1_0,
    /// 1.1.1–1.1.3
    E1_1_1,
    /// 1.1.4
    E1_1_4,
    /// 1.2.0
    E1_2_0,
    /// 1.2.1–1.2.2
    E1_2_1,
    /// 1.2.3
    E1_2_3,
    /// 1.2.4–1.2.5.1
    E1_2_4,
    /// 1.2.6–1.2.7
    E1_2_6,
    /// 1.2.8
    E1_2_8,
    /// 1.2.9
    E1_2_9,
    /// 1.2.10
    E1_2_10,
    /// 1.2.11
    E1_2_11,
    /// 1.2.12
    E1_2_12,
    /// 1.2.13–1.4
    E1_2_13,
}

impl Era {
    /// Every class, oldest first.
    pub const ALL: [Era; 17] = [
        Era::E1_0_1,
        Era::E1_0_4,
        Era::E1_0_6,
        Era::E1_1_0,
        Era::E1_1_1,
        Era::E1_1_4,
        Era::E1_2_0,
        Era::E1_2_1,
        Era::E1_2_3,
        Era::E1_2_4,
        Era::E1_2_6,
        Era::E1_2_8,
        Era::E1_2_9,
        Era::E1_2_10,
        Era::E1_2_11,
        Era::E1_2_12,
        Era::E1_2_13,
    ];

    /// The releases in this class, oldest first.
    pub fn releases(self) -> impl Iterator<Item = ZlibVersion> {
        ZlibVersion::ALL
            .into_iter()
            .filter(move |v| v.era() == self)
    }

    /// The newest release in this class.
    pub fn newest(self) -> ZlibVersion {
        self.releases().last().expect("non-empty class")
    }

    /// The oldest release in this class.
    pub fn oldest(self) -> ZlibVersion {
        self.releases().next().expect("non-empty class")
    }

    /// Whether the gzip container (`windowBits + 16`) exists.
    pub const fn has_gzip(self) -> bool {
        self as u8 >= Era::E1_2_1 as u8
    }
    /// Whether `deflateSetHeader()` exists.
    pub const fn has_gzip_header(self) -> bool {
        self as u8 >= Era::E1_2_3 as u8
    }
    /// Whether `Z_RLE` exists.
    pub const fn has_rle(self) -> bool {
        self as u8 >= Era::E1_2_1 as u8
    }
    /// Whether `Z_FIXED` exists.
    pub const fn has_fixed(self) -> bool {
        self as u8 >= Era::E1_2_3 as u8
    }
    /// Whether `deflate()` accepts `Z_BLOCK`.
    pub const fn has_block_flush(self) -> bool {
        self as u8 >= Era::E1_2_4 as u8
    }
    /// zlib header FLEVEL rule: `(level - 1) >> 1` capped at 3 up to 1.2.0, the
    /// strategy-aware 0/1/2/3 mapping from 1.2.1.
    pub const fn modern_flevel(self) -> bool {
        self as u8 >= Era::E1_2_1 as u8
    }
}

/// Which zlib behaviour to reproduce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Profile {
    /// Current zlib (1.2.13 through 1.4). For one-shot level 1–9 streams with
    /// memLevel 8 and the default strategy, the deflate data equals every release
    /// from 1.1.1 on (1.1.1–1.2.0 differ only in the FLEVEL header bits at levels
    /// 2 and 5).
    #[default]
    Stock,
    /// zlib 1.0.x (the 1.0.6–1.0.9 class; for one-shot streams all of 1.0.1–1.0.9
    /// are identical). Its deflate tokens equal Stock's; only the block
    /// boundaries differ (an early block cut checked every 4,096 symbols).
    Legacy1_0,
    /// Exactly one release's behaviour (resolved to its class).
    Release(ZlibVersion),
}

impl Profile {
    /// The behaviour class this profile reproduces.
    pub const fn era(self) -> Era {
        match self {
            Profile::Stock => Era::E1_2_13,
            Profile::Legacy1_0 => Era::E1_0_6,
            Profile::Release(v) => v.era(),
        }
    }

    /// Profile for a release string such as `"1.2.3"`.
    pub fn for_release(version: &str) -> Option<Profile> {
        version.parse().ok().map(Profile::Release)
    }

    /// The releases this profile reproduces exactly.
    pub fn releases(self) -> impl Iterator<Item = ZlibVersion> {
        self.era().releases()
    }
}

impl fmt::Display for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = self.era();
        let (a, b) = (e.oldest(), e.newest());
        match self {
            Profile::Stock => f.write_str("stock")?,
            Profile::Legacy1_0 => f.write_str("legacy-1.0")?,
            Profile::Release(v) => write!(f, "zlib-{v}")?,
        }
        if a == b {
            write!(f, " (zlib {a})")
        } else {
            write!(f, " (zlib {a}..{b})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_era_has_releases_in_order() {
        let mut last = None;
        for v in ZlibVersion::ALL {
            assert!(last <= Some(v.era()));
            last = Some(v.era());
            assert_eq!(v.as_str().parse::<ZlibVersion>(), Ok(v));
        }
        for e in Era::ALL {
            assert!(e.releases().count() >= 1);
        }
        assert_eq!(Profile::Stock.era().newest(), ZlibVersion::V1_4);
        assert_eq!(Profile::Legacy1_0.era().newest(), ZlibVersion::V1_0_9);
    }
}
