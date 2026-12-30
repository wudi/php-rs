//! XZ distributions must install without tar or xz on PATH.
#![cfg(unix)]

#[path = "support/composer_dist.rs"]
mod composer_dist;

use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn concatenated_xz_and_invalid_trailers() {
    // USTAR split inside the first file at byte 515. Python's lzma.compress
    // encoded the two halves with preset 1, CRC64 and SHA256 respectively,
    // separated by four padding bytes. No encoder is needed at test time.
    let mut data = hex::decode(concat!(
        "fd377a585a000004e6d6b4460200210110000000a8708e86e0020200485d003b9c8846bc970972a1",
        "522a2092fbb0d8e9b53f2808fd0354828bef0718b4bfc656a3b4fcb865bcc31ac730c57be2a3118f",
        "c762406bac00a16a1c7ce1c5f2fe39199537b8305d91c000b0eff3a2b1f1c3db0001648304000000",
        "84c41429b1c467fb020000000004595a00000000fd377a585a00000ae1fb0ca10200210110000000",
        "a8708e86e025fc00725d00001f0f25abd8a34b414bd7e23cae92f54c7320ebe22a61760f16a38b5c",
        "3b237557df89c9eee86b1ed95cd446bcb0da3bd55d0250b3280f237edfb12d0499ccc1b4c0bcdd4b",
        "d3b70591510fc4914bcfd6923ac1ea93bec24d82090c9aedbe51a64c8d946da2786c757eeabe0e0d",
        "d92bb93500000000fc786102a41e62d6f4cf6ce08947063ad6a64e56719048962fff9eab52a94cd5",
        "0001a601fd4b0000c5a3b339b6e9df1c02000000000a595a",
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for kind in ["xz", "tar"] {
        let package = composer_dist::install(root, kind, kind, "tar.xz", &data, None);
        assert_eq!(fs::read(package.join("link")).unwrap(), b"abc\0xyz");
        let mode = fs::metadata(package.join("bin/tool"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o700, 0o700);
        #[cfg(target_os = "macos")]
        {
            let link_mode = fs::symlink_metadata(package.join("link"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(link_mode & 0o700, 0o600);
        }
    }
    let error = Some("tar.xz extraction failed");
    composer_dist::install(
        root,
        "truncated",
        "xz",
        "tar.xz",
        &data[..data.len() - 3],
        error,
    );
    // Flip the CRC of the second footer, after TAR has seen its end marker.
    let footer = data.len() - 12;
    data[footer] ^= 1;
    composer_dist::install(root, "bad-checksum", "tar", "tar.xz", &data, error);
}
