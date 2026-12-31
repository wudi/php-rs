//! The Rust crates supply the codecs. The prefix on LZ4 blocks is phpredis's
//! native-endian length and CRC-8, rather than a standard LZ4 frame.

pub(super) fn supported(kind: i64) -> bool {
    kind == 0
        || (kind == 1 && cfg!(feature = "ext-redis-lzf"))
        || (kind == 2 && cfg!(feature = "ext-redis-zstd"))
        || (kind == 3 && cfg!(feature = "ext-redis-lz4"))
}

pub(super) fn compress(kind: i64, _level: i64, _bytes: &[u8]) -> Option<Vec<u8>> {
    match kind {
        #[cfg(feature = "ext-redis-lzf")]
        1 => {
            if _bytes.is_empty() {
                return None;
            }
            lzf::compress(_bytes).ok().or_else(|| {
                // The crate only emits a smaller block. phpredis allocates
                // room for the literals even when compression expands data.
                let mut block = Vec::new();
                for run in _bytes.chunks(32) {
                    block.push((run.len() - 1) as u8);
                    block.extend_from_slice(run);
                }
                Some(block)
            })
        }
        #[cfg(feature = "ext-redis-zstd")]
        2 => {
            let level = if _level <= 0 {
                3
            } else {
                _level.min(i64::from(zstd::zstd_safe::max_c_level())) as i32
            };
            zstd::bulk::compress(_bytes, level).ok()
        }
        #[cfg(feature = "ext-redis-lz4")]
        3 => {
            let length = i32::try_from(_bytes.len()).ok()?;
            if length == 0 {
                return None;
            }
            let bound = rs_lz4::compress_bound(length);
            if bound <= 0 {
                return None;
            }
            let mut packed = vec![0; 5 + bound as usize];
            let n = if (1..=12).contains(&_level) {
                rs_lz4::hc::compress_hc(_bytes, &mut packed[5..], _level as i32)
            } else {
                rs_lz4::block::compress_default(_bytes, &mut packed[5..])
            };
            if n <= 0 {
                return None;
            }
            packed.truncate(5 + n as usize);
            let length = length.to_ne_bytes();
            packed[0] = LZ4_CRC.checksum(&length);
            packed[1..5].copy_from_slice(&length);
            Some(packed)
        }
        _ => None,
    }
}

#[cfg(feature = "ext-redis-lz4")]
const LZ4_CRC: crc::Crc<u8> = crc::Crc::<u8>::new(&crc::CRC_8_NRSC_5);

pub(super) fn decompress(kind: i64, _bytes: &[u8]) -> Option<Vec<u8>> {
    match kind {
        #[cfg(feature = "ext-redis-lzf")]
        1 => {
            if _bytes.is_empty() {
                return None;
            }
            let mut capacity = _bytes.len().checked_mul(2)?;
            // An LZF match consumes at least two input bytes and expands
            // to at most 264 bytes. Bound retries on malformed input.
            let limit = _bytes.len().saturating_mul(132);
            loop {
                match lzf::decompress(_bytes, capacity) {
                    Ok(value) => return Some(value),
                    Err(lzf::LzfError::BufferTooSmall) if capacity < limit => {
                        capacity = capacity.saturating_mul(2).min(limit);
                    }
                    Err(_) => return None,
                }
            }
        }
        #[cfg(feature = "ext-redis-zstd")]
        2 => {
            let size = zstd::zstd_safe::get_frame_content_size(_bytes).ok()??;
            let size = i32::try_from(size).ok()? as usize;
            zstd::bulk::decompress(_bytes, size)
                .ok()
                .filter(|decoded| decoded.len() == size)
        }
        #[cfg(feature = "ext-redis-lz4")]
        3 => {
            let [checksum, length @ ..] = _bytes.get(..5)? else {
                return None;
            };
            let length: [u8; 4] = length.try_into().ok()?;
            if *checksum != LZ4_CRC.checksum(&length) {
                return None;
            }
            let length = i32::from_ne_bytes(length);
            let block = &_bytes[5..];
            if length <= 0 || length as usize > block.len().saturating_mul(255) {
                return None;
            }
            let mut decoded = vec![0; length as usize];
            let n = rs_lz4::decode::decompress_safe(block, &mut decoded);
            (n == length).then_some(decoded)
        }
        _ => None,
    }
}

// Frames written by phpredis 6.3.0, including its private LZ4 header.
#[cfg(all(test, feature = "ext-redis-lz4"))]
#[test]
fn phpredis_lz4_blocks() {
    let data = b"abc".repeat(20);
    let length = 60_i32.to_ne_bytes();
    let mut frame = vec![LZ4_CRC.checksum(&length)];
    frame.extend_from_slice(&length);
    frame.extend_from_slice(b"\x3fabc\x03\x00\x21\x50bcabc");
    if cfg!(target_endian = "little") {
        assert_eq!(frame[0], 0x8d);
    }
    assert_eq!(decompress(3, &frame).unwrap(), data);
    for level in [0, 1, 9, 12, 13] {
        let encoded = compress(3, level, &data).unwrap();
        assert_eq!(&encoded[..5], &frame[..5]);
        assert_eq!(decompress(3, &encoded).unwrap(), data);
    }
    frame[0] ^= 1;
    assert!(decompress(3, &frame).is_none());
    let length = i32::MAX.to_ne_bytes();
    frame[0] = LZ4_CRC.checksum(&length);
    frame[1..5].copy_from_slice(&length);
    assert!(decompress(3, &frame).is_none());
}

#[cfg(all(test, feature = "ext-redis-zstd"))]
#[test]
fn phpredis_zstd_frames() {
    let frame = b"\x28\xb5\x2f\xfd\x20\x3c\x4d\x00\x00\x18abc\x01\x00\xf6\x74\x43";
    let data = b"abc".repeat(20);
    assert_eq!(decompress(2, frame).unwrap(), data);
    for level in [-1, 0, 1, 12, 22, 23] {
        let encoded = compress(2, level, &data).unwrap();
        assert_eq!(decompress(2, &encoded).unwrap(), data);
    }
    assert!(decompress(2, &frame[..frame.len() - 1]).is_none());
    // phpredis requires the content size, unlike a streaming ZIP reader.
    let streaming = b"\x28\xb5\x2f\xfd\x00\x58\x4d\x00\x00\x18abc\x01\x00\xf6\x74\x43";
    assert!(decompress(2, streaming).is_none());
}
