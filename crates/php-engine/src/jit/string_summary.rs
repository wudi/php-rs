//! Scalar-only native representation of immutable string inspections.
//!
//! No string owner, payload pointer or Rust container layout crosses this
//! boundary. Entry rejects lengths that cannot fit instead of truncating them.

#![forbid(unsafe_code)]

pub(super) const LENGTH_SHIFT: i64 = 8;

pub(super) fn encode(bytes: &[u8]) -> Option<i64> {
    encode_parts(bytes.len(), bytes.first().copied().unwrap_or(0))
}

fn encode_parts(len: usize, first: u8) -> Option<i64> {
    let len = u64::try_from(len).ok()?;
    if len > u64::MAX >> LENGTH_SHIFT {
        return None;
    }
    Some(((len << LENGTH_SHIFT) | u64::from(first)) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_summary_preserves_binary_length_and_unsigned_first_byte() {
        assert_eq!(encode(b""), Some(0));
        for first in 0..=255 {
            for len in [1, 2, 25, 8192] {
                let bytes = vec![first; len];
                let bits = encode(&bytes).unwrap() as u64;
                assert_eq!(bits >> LENGTH_SHIFT, len as u64);
                assert_eq!(bits & 255, u64::from(first));
            }
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn summary_boundary_rejects_unrepresentable_lengths_without_allocating() {
        let max = (u64::MAX >> LENGTH_SHIFT) as usize;
        assert_eq!(encode_parts(max, 255), Some(-1));
        assert_eq!(
            (encode_parts(max, 0).unwrap() as u64) >> LENGTH_SHIFT,
            max as u64
        );
        assert_eq!(encode_parts(max + 1, 0), None);
        assert_eq!(encode_parts(usize::MAX, 0), None);
    }
}
