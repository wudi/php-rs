//! In-memory MaxMind DB image: metadata, search tree and data section.

use std::net::IpAddr;

use super::decode::{self, Builder, Fields, Scalar};
use super::error::{Error, Result};

const METADATA_MARKER: &[u8] = b"\xab\xcd\xefMaxMind.com";
const METADATA_BLOCK_MAX_SIZE: usize = 128 * 1024;
const SEPARATOR: usize = 16;
/// Largest image accepted. Keeps every offset representable on 32-bit targets.
pub(super) const MAX_FILE_SIZE: u64 = 1 << 30;

#[derive(Clone, Copy)]
enum Layout {
    Bits24,
    Bits28,
    Bits32,
}

impl Layout {
    fn node_bytes(self) -> usize {
        match self {
            Self::Bits24 => 6,
            Self::Bits28 => 7,
            Self::Bits32 => 8,
        }
    }
}

/// Parsed database shared by readers.
pub(super) struct Database {
    bytes: Vec<u8>,
    node_count: u32,
    layout: Layout,
    ipv6: bool,
    data_offset: usize,
    metadata_offset: usize,
    ipv4_start: (u32, u16),
}

/// Result of a tree search.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lookup {
    pub offset: Option<u32>,
    pub prefix_len: u16,
}

impl Database {
    pub(super) fn open(bytes: Vec<u8>) -> Result<Self> {
        let metadata_offset = find_metadata(&bytes).ok_or(Error::InvalidMetadata)?;
        let fields = Fields::new(&bytes[metadata_offset..])?;
        let scalar = |name: &[u8]| fields.get(name)?.scalar();
        let uint16 = |name: &[u8]| match scalar(name)? {
            Scalar::Uint16(v) => Ok(v),
            _ => Err(Error::InvalidMetadata),
        };

        let node_count = match scalar(b"node_count")? {
            Scalar::Uint32(v) if v != 0 => v,
            _ => return Err(Error::InvalidMetadata),
        };
        let layout = match uint16(b"record_size")? {
            24 => Layout::Bits24,
            28 => Layout::Bits28,
            32 => Layout::Bits32,
            0 => return Err(Error::InvalidMetadata),
            _ => return Err(Error::UnknownDatabaseFormat),
        };
        let ipv6 = match uint16(b"ip_version")? {
            4 => false,
            6 => true,
            _ => return Err(Error::InvalidMetadata),
        };
        if !matches!(scalar(b"database_type")?, Scalar::Utf8(_)) {
            return Err(Error::InvalidMetadata);
        }
        fields.get(b"languages")?.expect_strings(false)?;
        match uint16(b"binary_format_major_version")? {
            2 => {}
            0 => return Err(Error::InvalidMetadata),
            _ => return Err(Error::UnknownDatabaseFormat),
        }
        uint16(b"binary_format_minor_version")?;
        if !matches!(scalar(b"build_epoch")?, Scalar::Uint64(1..)) {
            return Err(Error::InvalidMetadata);
        }
        fields.get(b"description")?.expect_strings(true)?;

        let data_offset = u64::from(node_count) * layout.node_bytes() as u64 + SEPARATOR as u64;
        if data_offset + 3 > bytes.len() as u64 {
            return Err(Error::InvalidMetadata);
        }
        let mut db = Self {
            bytes,
            node_count,
            layout,
            ipv6,
            data_offset: data_offset as usize,
            metadata_offset,
            ipv4_start: (0, 0),
        };
        if ipv6 {
            db.ipv4_start = db.walk(0, (0, 0), 96);
        }
        Ok(db)
    }

    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn lookup(&self, addr: IpAddr) -> Result<Lookup> {
        let (bits, start, depth, adjust) = match (self.ipv6, addr) {
            (false, IpAddr::V4(a)) => (u128::from(a.to_bits()) << 96, (0, 0), 32, 0),
            (false, IpAddr::V6(_)) => return Err(Error::Ipv6LookupInIpv4Database),
            (true, IpAddr::V6(a)) => (a.to_bits(), (0, 0), 128, 0),
            (true, IpAddr::V4(a)) => (u128::from(a.to_bits()), self.ipv4_start, 128, 96),
        };
        let (node, bit) = self.walk(bits, start, depth);
        let offset = if node == self.node_count {
            None
        } else {
            // A walk that ends inside the tree is corrupt.
            let offset = node
                .checked_sub(self.node_count)
                .and_then(|o| o.checked_sub(SEPARATOR as u32))
                .filter(|&o| (o as usize) < self.bytes.len() - self.data_offset)
                .ok_or(Error::CorruptSearchTree)?;
            Some(offset)
        };
        Ok(Lookup {
            offset,
            prefix_len: bit.saturating_sub(adjust),
        })
    }

    fn walk(&self, bits: u128, start: (u32, u16), depth: u16) -> (u32, u16) {
        let tree = &self.bytes[..self.data_offset - SEPARATOR];
        let count = self.node_count;
        match self.layout {
            Layout::Bits24 => descend::<6>(tree, count, bits, start, depth, |n, right| {
                let i = usize::from(right) * 3;
                u32::from_be_bytes([0, n[i], n[i + 1], n[i + 2]])
            }),
            Layout::Bits28 => descend::<7>(tree, count, bits, start, depth, |n, right| {
                if right {
                    u32::from_be_bytes([n[3] & 0x0f, n[4], n[5], n[6]])
                } else {
                    u32::from_be_bytes([n[3] >> 4, n[0], n[1], n[2]])
                }
            }),
            Layout::Bits32 => descend::<8>(tree, count, bits, start, depth, |n, right| {
                let i = usize::from(right) * 4;
                u32::from_be_bytes([n[i], n[i + 1], n[i + 2], n[i + 3]])
            }),
        }
    }

    pub(super) fn decode_data<B: Builder>(&self, offset: u32, b: &mut B) -> Result<B::Value> {
        decode::decode(&self.bytes[self.data_offset..], offset as usize, b)
    }

    pub(super) fn decode_metadata<B: Builder>(&self, b: &mut B) -> Result<B::Value> {
        decode::decode(&self.bytes[self.metadata_offset..], 0, b)
    }
}

/// Follow address bits from the most significant one. `tree` holds exactly
/// `count` nodes.
#[inline(always)]
fn descend<const N: usize>(
    tree: &[u8],
    count: u32,
    bits: u128,
    (mut node, mut bit): (u32, u16),
    depth: u16,
    child: impl Fn(&[u8; N], bool) -> u32,
) -> (u32, u16) {
    let (nodes, _) = tree.as_chunks::<N>();
    while bit < depth && node < count {
        let right = (bits >> (127 - bit)) & 1 == 1;
        node = child(&nodes[node as usize], right);
        bit += 1;
    }
    (node, bit)
}

/// Offset just after the last metadata marker in the file's tail.
fn find_metadata(bytes: &[u8]) -> Option<usize> {
    let tail = bytes.len().saturating_sub(METADATA_BLOCK_MAX_SIZE);
    let found = memchr::memmem::rfind(&bytes[tail..], METADATA_MARKER)?;
    let start = tail + found + METADATA_MARKER.len();
    (start < bytes.len()).then_some(start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use decode::tests::{Tree, Value};

    fn text(s: &str) -> Vec<u8> {
        [&[0x40 | s.len() as u8], s.as_bytes()].concat()
    }

    fn fixture(record_bits: u8, ip_version: u8, tree: &[u8], nodes: u8) -> Vec<u8> {
        let mut out = tree.to_vec();
        out.extend([0; SEPARATOR]);
        out.extend(text("hit"));
        out.extend(METADATA_MARKER);
        let fields: [(&str, Vec<u8>); 9] = [
            ("node_count", vec![0xc1, nodes]),
            ("record_size", vec![0xa1, record_bits]),
            ("ip_version", vec![0xa1, ip_version]),
            ("database_type", text("Test")),
            ("languages", [vec![1, 4], text("en")].concat()),
            ("binary_format_major_version", vec![0xa1, 2]),
            ("binary_format_minor_version", vec![0xa0]),
            ("build_epoch", vec![1, 2, 1]),
            (
                "description",
                [vec![0xe1], text("en"), text("Test")].concat(),
            ),
        ];
        out.push(0xe0 | fields.len() as u8);
        for (key, value) in fields {
            out.extend(text(key));
            out.extend(value);
        }
        out
    }

    fn find(db: &Database, ip: &str) -> Result<(Option<u32>, u16)> {
        db.lookup(ip.parse().unwrap())
            .map(|l| (l.offset, l.prefix_len))
    }

    #[test]
    fn walks_every_layout() {
        // One node: left is empty (1), right points at the data (17).
        for (bits, tree) in [
            (24, vec![0, 0, 1, 0, 0, 17]),
            (28, vec![0, 0, 1, 0, 0, 0, 17]),
            (32, vec![0, 0, 0, 1, 0, 0, 0, 17]),
        ] {
            let db = Database::open(fixture(bits, 4, &tree, 1)).unwrap();
            assert_eq!(find(&db, "1.2.3.4"), Ok((None, 1)));
            assert_eq!(find(&db, "200.0.0.1"), Ok((Some(0), 1)));
            assert_eq!(find(&db, "::1"), Err(Error::Ipv6LookupInIpv4Database));
            assert_eq!(
                db.decode_data(0, &mut Tree),
                Ok(Value::Text(b"hit".to_vec()))
            );
        }
    }

    #[test]
    fn maps_ipv4_into_ipv6_trees() {
        // Node 0 loops on itself; node 1 is unreachable.
        let tree = [0, 0, 0, 0, 0, 18, 0, 0, 2, 0, 0, 2];
        let db = Database::open(fixture(24, 6, &tree, 2)).unwrap();
        assert_eq!(find(&db, "0.0.0.0"), Err(Error::CorruptSearchTree));
        assert_eq!(find(&db, "1.2.3.4"), Ok((Some(0), 8)));
        assert_eq!(find(&db, "8000::"), Ok((Some(0), 1)));
    }

    #[test]
    fn rejects_invalid_files() {
        assert!(Database::open(vec![0; 8]).is_err());
        assert!(Database::open(METADATA_MARKER.to_vec()).is_err());
        assert!(Database::open(fixture(24, 4, &[0; 6], 200)).is_err());
    }
}
