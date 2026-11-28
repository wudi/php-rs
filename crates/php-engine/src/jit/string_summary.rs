//! Scalar string inspection metadata plus an execution-local owner index.

#![forbid(unsafe_code)]

pub(super) const LENGTH_SHIFT: i64 = 8;
pub(super) const LENGTH_MASK: u64 = u32::MAX as u64;
pub(super) const OWNER_SHIFT: u32 = 40;
pub(super) const MAX_OWNERS: usize = (1 << 24) - 1;

pub(super) fn encode(bytes: &[u8], owner: usize) -> Option<i64> {
    encode_parts(bytes.len(), bytes.first().copied().unwrap_or(0), owner)
}
fn encode_parts(len: usize, first: u8, owner: usize) -> Option<i64> {
    let len = u64::try_from(len).ok()?;
    if len > LENGTH_MASK || owner == 0 || owner > MAX_OWNERS {
        return None;
    }
    Some(
        (((owner as u64) << OWNER_SHIFT) | ((len as u64) << LENGTH_SHIFT) | u64::from(first))
            as i64,
    )
}
pub(super) fn owner(word: i64) -> Option<usize> {
    let owner = (word as u64 >> OWNER_SHIFT) as usize;
    owner.checked_sub(1)
}
pub(super) fn length(word: i64) -> usize {
    ((word as u64 >> LENGTH_SHIFT) & LENGTH_MASK) as usize
}

pub(super) fn first_byte(word: i64) -> u8 {
    word as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scalar_summary_preserves_binary_length_and_unsigned_first_byte() {
        assert_ne!(encode(b"", 1), Some(0));
        for first in 0..=255 {
            for len in [1, 2, 25, 8192] {
                let bytes = vec![first; len];
                for id in [1, 17, MAX_OWNERS] {
                    let word = encode(&bytes, id).unwrap();
                    assert_eq!(owner(word), Some(id - 1));
                    assert_eq!(length(word), len);
                    assert_eq!(first_byte(word), first);
                }
            }
        }
    }
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn summary_boundary_rejects_unrepresentable_lengths_without_allocating() {
        let max = LENGTH_MASK as usize;
        assert_eq!(encode_parts(max, 255, MAX_OWNERS), Some(-1));
        assert_eq!(length(encode_parts(max, 0, MAX_OWNERS).unwrap()), max);
        assert_eq!(encode_parts(max + 1, 0, 1), None);
        assert_eq!(encode_parts(usize::MAX, 0, 1), None);
        assert_eq!(encode_parts(1, 0, 0), None);
        assert_eq!(encode_parts(1, 0, MAX_OWNERS + 1), None);
        assert_eq!(owner(0), None);
    }
}
