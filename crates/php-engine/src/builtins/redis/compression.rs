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
            let level = if (1..=12).contains(&_level) {
                lz4::block::CompressionMode::HIGHCOMPRESSION(_level as i32)
            } else {
                lz4::block::CompressionMode::DEFAULT
            };
            let block = lz4::block::compress(_bytes, Some(level), false).ok()?;
            let mut packed = Vec::with_capacity(5 + block.len());
            let length = length.to_ne_bytes();
            packed.push(LZ4_CRC.checksum(&length));
            packed.extend_from_slice(&length);
            packed.extend(block);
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
            lz4::block::decompress(block, Some(length)).ok()
        }
        _ => None,
    }
}
