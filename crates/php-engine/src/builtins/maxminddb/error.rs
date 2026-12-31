//! MaxMind DB failures and their `MMDB_strerror` text.

/// Decoder and lookup failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    CorruptSearchTree,
    InvalidMetadata,
    UnknownDatabaseFormat,
    InvalidData,
    Ipv6LookupInIpv4Database,
    DecoderLimit,
    /// A well-formed value whose type the PHP binding cannot represent.
    UnsupportedType(u16),
}

impl Error {
    pub(super) fn strerror(self) -> &'static str {
        match self {
            Self::CorruptSearchTree => "The MaxMind DB file's search tree is corrupt",
            Self::InvalidMetadata => "The MaxMind DB file contains invalid metadata",
            Self::UnknownDatabaseFormat => {
                "The MaxMind DB file is in a format this library can't handle (unknown record size or binary format version)"
            }
            Self::InvalidData | Self::UnsupportedType(_) => {
                "The MaxMind DB file's data section contains bad data (unknown data type or corrupt data)"
            }
            Self::Ipv6LookupInIpv4Database => {
                "You attempted to look up an IPv6 address in an IPv4-only database"
            }
            Self::DecoderLimit => {
                "The decoded data structure exceeds the configured resource limits"
            }
        }
    }
}

pub(super) type Result<T> = std::result::Result<T, Error>;
