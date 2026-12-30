# zlib-historic for php-rs

This is an altered, encoder-only copy of
[zlib-historic 0.1.0](https://crates.io/crates/zlib-historic/0.1.0).
The original Rust port is by jidoughost and derives from the zlib deflate
and tree implementations by Jean-loup Gailly and Mark Adler. See LICENSE
and the source headers for attribution.

The php-rs changes remove the decoder, identification helpers and no-std
configuration. The encoder accepts a caller's output buffer size for stored
blocks and uses the zlib 1.2.12 fixed-tree decision on macOS. These affect
the bytes returned by PHP even when the decompressed contents are identical.
No native zlib code is built or linked by this crate.
