//! Composer ZIP creation must also work with neither ext-zip nor external tools.
#![cfg(unix)]

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

#[test]
fn zip_matches_composer_with_fixed_file_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let create = |name: &str, bytes: &[u8], mode| {
        let path = source.join(name);
        fs::write(&path, bytes).unwrap();
        let file = File::open(path).unwrap();
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1609556645))
            .unwrap();
    };
    create(
        "composer.json",
        br#"{"name":"test/fixture","version":"1.0.0"}"#,
        0o644,
    );
    create("empty", b"", 0o644);
    // Equal sizes select storage. One more byte makes deflate worthwhile.
    create("a", b"11111", 0o644);
    create("b", b"111111", 0o644);
    create("中文", &b"abc\0".repeat(10000), 0o751);
    let bytes: Vec<_> = (0..75001).map(|i| (i * 11 + (i >> 11)) as u8).collect();
    create("stream", &bytes, 0o644);
    let result = Command::new(env!("CARGO_BIN_EXE_php-rs"))
        .current_dir(&source)
        .env("HOME", root)
        .env("COMPOSER_HOME", root.join("home"))
        .env("COMPOSER_DISABLE_NETWORK", "1")
        .env_remove("COMPOSER")
        .env("PATH", root.join("no-tools"))
        .env("TZ", "UTC")
        .args([
            "composer",
            "archive",
            "--format=zip",
            "--dir=..",
            "--file=output",
            "--no-scripts",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let archive = fs::read(root.join("output.zip")).unwrap();
    // Composer 2.11.2, PHP 8.5.14-dev, libzip 1.12.1, TZ=UTC.
    assert_eq!(
        hex::encode(Sha256::digest(archive)),
        "28cd9c2d85a95c26d71a2193eb3b319dedd8818622fbc764d0a8c323646410f9"
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn failed_source_does_not_replace_an_existing_archive() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("package.zip");
    fs::write(&output, b"previous").unwrap();
    let name = std::path::Path::new("missing");
    let missing = temp.path().join(name);
    let result = php_engine::builtins::zip::write_archive(
        &output,
        [(name, Some((missing.as_path(), 0o100644)))],
    );
    assert!(result.is_err());
    assert_eq!(fs::read(output).unwrap(), b"previous");
}
