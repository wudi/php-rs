//! Typed v19 magic records, decoded without alignment or struct casts.
#![forbid(unsafe_code)]

pub(super) const RECORD_SIZE: usize = 432;

#[derive(Clone, Copy)]
#[repr(C, align(8))]
pub(super) struct Rule {
    pub(super) level: u16,
    pub(super) flags: u8,
    pub(super) factor: u8,
    pub(super) relation: u8,
    pub(super) value_len: u8,
    pub(super) kind: u8,
    pub(super) indirect_kind: u8,
    pub(super) indirect_op: u8,
    pub(super) mask_op: u8,
    pub(super) conditional: u8,
    pub(super) factor_op: u8,
    pub(super) offset: i32,
    pub(super) indirect_offset: i32,
    pub(super) line: u32,
    pub(super) operands: [u8; 136],
    pub(super) description: [u8; 64],
    pub(super) mime: [u8; 80],
    pub(super) apple: [u8; 8],
    pub(super) extension: [u8; 120],
}

const _: () = assert!(size_of::<Rule>() == 432);

impl Rule {
    pub(super) const ZERO: Self = Self::decode(&[0; RECORD_SIZE], false);

    pub(super) fn compare_wire(&self, other: &Self) -> std::cmp::Ordering {
        let bytes = |r: &Self| {
            [
                r.flags,
                r.factor,
                r.relation,
                r.value_len,
                r.kind,
                r.indirect_kind,
                r.indirect_op,
                r.mask_op,
                r.conditional,
                r.factor_op,
            ]
        };
        self.level
            .to_ne_bytes()
            .cmp(&other.level.to_ne_bytes())
            .then_with(|| bytes(self).cmp(&bytes(other)))
            .then_with(|| self.offset.to_ne_bytes().cmp(&other.offset.to_ne_bytes()))
            .then_with(|| {
                self.indirect_offset
                    .to_ne_bytes()
                    .cmp(&other.indirect_offset.to_ne_bytes())
            })
            .then_with(|| self.operands.cmp(&other.operands))
            .then_with(|| self.description.cmp(&other.description))
            .then_with(|| self.mime.cmp(&other.mime))
            .then_with(|| self.apple.cmp(&other.apple))
            .then_with(|| self.extension.cmp(&other.extension))
    }

    pub(super) const fn decode(bytes: &[u8], swap: bool) -> Self {
        assert!(bytes.len() == RECORD_SIZE);
        let word16 = u16::from_ne_bytes(field(bytes, 0));
        let offset = i32::from_ne_bytes(field(bytes, 12));
        let indirect_offset = i32::from_ne_bytes(field(bytes, 16));
        let line = u32::from_ne_bytes(field(bytes, 20));
        let mut operands: [u8; 136] = field(bytes, 24);
        if swap {
            if matches!(bytes[6], 5 | 13 | 17..=20 | 41 | 45 | 46 | 59) {
                reverse(&mut operands, 0, 4);
                reverse(&mut operands, 4, 4);
            } else {
                reverse(&mut operands, 0, 8);
                reverse(&mut operands, 8, 8);
            }
        }
        Self {
            level: if swap { word16.swap_bytes() } else { word16 },
            flags: bytes[2],
            factor: bytes[3],
            relation: bytes[4],
            value_len: bytes[5],
            kind: bytes[6],
            indirect_kind: bytes[7],
            indirect_op: bytes[8],
            mask_op: bytes[9],
            conditional: bytes[10],
            factor_op: bytes[11],
            offset: if swap { offset.swap_bytes() } else { offset },
            indirect_offset: if swap {
                indirect_offset.swap_bytes()
            } else {
                indirect_offset
            },
            line: if swap { line.swap_bytes() } else { line },
            operands,
            description: field(bytes, 160),
            mime: field(bytes, 224),
            apple: field(bytes, 304),
            extension: field(bytes, 312),
        }
    }

    /// Host-order wire bytes, including every reserved operand byte. Sorting
    /// ignores the source line but compares all other bytes as libmagic does.
    #[cfg(test)]
    pub(super) fn encode(&self) -> [u8; RECORD_SIZE] {
        let mut bytes = [0; RECORD_SIZE];
        bytes[..2].copy_from_slice(&self.level.to_ne_bytes());
        bytes[2..12].copy_from_slice(&[
            self.flags,
            self.factor,
            self.relation,
            self.value_len,
            self.kind,
            self.indirect_kind,
            self.indirect_op,
            self.mask_op,
            self.conditional,
            self.factor_op,
        ]);
        bytes[12..16].copy_from_slice(&self.offset.to_ne_bytes());
        bytes[16..20].copy_from_slice(&self.indirect_offset.to_ne_bytes());
        bytes[20..24].copy_from_slice(&self.line.to_ne_bytes());
        bytes[24..160].copy_from_slice(&self.operands);
        bytes[160..224].copy_from_slice(&self.description);
        bytes[224..304].copy_from_slice(&self.mime);
        bytes[304..312].copy_from_slice(&self.apple);
        bytes[312..].copy_from_slice(&self.extension);
        bytes
    }
}

const fn field<const N: usize>(bytes: &[u8], start: usize) -> [u8; N] {
    let (_, tail) = bytes.split_at(start);
    let (source, _) = tail.split_at(N);
    let mut field = [0; N];
    field.copy_from_slice(source);
    field
}

const fn reverse(bytes: &mut [u8], start: usize, len: usize) {
    let mut i = 0;
    while i < len / 2 {
        bytes.swap(start + i, start + len - i - 1);
        i += 1;
    }
}

const EMBEDDED_BYTES: &[u8; 10_355_712] = include_bytes!("../../../third_party/fileinfo/magic.mgc");
const SWAP: bool = u32::from_ne_bytes(field(EMBEDDED_BYTES, 0)) != 0xf11e_041c;
// Preserve the old swapped-embedded-copy preflight even though the typed
// image is already decoded in the compiler on a non-native database target.
pub(super) const EMBEDDED_COPY_SIZE: Option<usize> = if SWAP {
    Some(EMBEDDED_BYTES.len())
} else {
    None
};
const fn header_word(start: usize) -> u32 {
    let word = u32::from_ne_bytes(field(EMBEDDED_BYTES, start));
    if SWAP { word.swap_bytes() } else { word }
}
pub(super) const EMBEDDED_COUNTS: [u32; 2] = [header_word(8), header_word(12)];
const RULE_COUNT: usize = EMBEDDED_COUNTS[0] as usize + EMBEDDED_COUNTS[1] as usize;

// Independent small const blocks bound the evaluator's per-query work. This
// retains a single typed static image without runtime decoding or a second blob.
const CHUNK_SIZE: usize = 64;
const CHUNK_COUNT: usize = RULE_COUNT.div_ceil(CHUNK_SIZE);
const fn decode_chunk(start: usize) -> [Rule; CHUNK_SIZE] {
    assert!(header_word(0) == 0xf11e_041c && header_word(4) == 19);
    assert!((RULE_COUNT + 1) * RECORD_SIZE <= EMBEDDED_BYTES.len());
    let mut rules = [Rule::ZERO; CHUNK_SIZE];
    let mut i = 0;
    while i < CHUNK_SIZE && start + i < RULE_COUNT {
        let (_, tail) = EMBEDDED_BYTES.split_at((start + i + 1) * RECORD_SIZE);
        let (record, _) = tail.split_at(RECORD_SIZE);
        rules[i] = Rule::decode(record, SWAP);
        i += 1;
    }
    rules
}
macro_rules! typed_database {
    ($($start:expr,)*) => {
        static EMBEDDED_CHUNKS: [[Rule; CHUNK_SIZE]; CHUNK_COUNT] = [$(const { decode_chunk($start) }),*];
    };
}
include!("embedded_chunks.rs");

pub(super) fn embedded_rules() -> &'static [Rule] {
    &EMBEDDED_CHUNKS.as_flattened()[..RULE_COUNT]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorting_compares_host_wire_bytes_except_the_source_line() {
        let base = [0x93; RECORD_SIZE];
        for offset in 0..RECORD_SIZE {
            for value in [0, 1, 127, 128, 255] {
                let mut changed = base;
                changed[offset] = value;
                let expected = base[..20]
                    .cmp(&changed[..20])
                    .then_with(|| base[24..].cmp(&changed[24..]));
                assert_eq!(
                    Rule::decode(&base, false).compare_wire(&Rule::decode(&changed, false)),
                    expected,
                    "offset {offset}"
                );
            }
        }
    }

    #[test]
    fn native_wire_records_round_trip_every_field_and_reserved_byte() {
        let mut bytes = [0; RECORD_SIZE];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = (i.wrapping_mul(73) + 29) as u8;
        }
        let rule = Rule::decode(&bytes, false);
        assert_eq!(
            rule.offset,
            i32::from_ne_bytes(bytes[12..16].try_into().unwrap())
        );
        assert_eq!(rule.mime, bytes[224..304]);
        assert_eq!(rule.extension, bytes[312..432]);
        assert_eq!(rule.encode(), bytes);
    }

    #[test]
    fn swapped_records_preserve_the_v19_string_and_numeric_operand_boundaries() {
        for kind in 0..=255u8 {
            let mut wire = [0; RECORD_SIZE];
            for (i, byte) in wire.iter_mut().enumerate() {
                *byte = (i.wrapping_mul(37) + 11) as u8;
            }
            wire[6] = kind;
            let mut expected = wire;
            expected[..2].reverse();
            for field in expected[12..24].as_chunks_mut::<4>().0 {
                field.reverse();
            }
            if matches!(kind, 5 | 13 | 17..=20 | 41 | 45 | 46 | 59) {
                expected[24..28].reverse();
                expected[28..32].reverse();
            } else {
                expected[24..32].reverse();
                expected[32..40].reverse();
            }
            assert_eq!(Rule::decode(&wire, true).encode(), expected, "kind {kind}");
        }
    }

    #[test]
    fn typed_embedded_image_matches_every_source_record_without_runtime_copying() {
        let rules = embedded_rules();
        assert_eq!(rules.len(), RULE_COUNT);
        for (index, rule) in rules.iter().enumerate() {
            let wire = &EMBEDDED_BYTES[(index + 1) * RECORD_SIZE..(index + 2) * RECORD_SIZE];
            let host = rule.encode();
            if !SWAP {
                assert_eq!(host.as_slice(), wire, "record {index}");
            } else {
                assert_eq!(host, Rule::decode(wire, true).encode());
            }
        }
    }
}
