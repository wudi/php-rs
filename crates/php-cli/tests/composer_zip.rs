//! Composer ZIP creation and installation must also work with neither ext-zip nor external tools.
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

#[test]
fn install_zip_without_external_tools_and_reject_broken_packages() {
    use serde_json::json;
    use std::io::{Cursor, Write};
    use zip::{CompressionMethod, DateTime, ZipWriter, write::SimpleFileOptions};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let archive = root.join("dist.zip");
    let project = json!({
        "name":"test/project", "version":"1.0.0",
        "repositories":[{"type":"package","package":{
            "name":"test/library","version":"1.0.0",
            "dist":{"type":"zip","url":url::Url::from_file_path(&archive).unwrap().as_str()}
        }},{"packagist.org":false}],
        "require":{"test/library":"1.0.0"}
    });
    let install = |name: &str, bytes: &[u8], success: bool| {
        let cwd = root.join(name);
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("composer.json"), project.to_string()).unwrap();
        fs::write(&archive, bytes).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_php-rs"))
            .current_dir(&cwd)
            .env("HOME", root)
            .env("COMPOSER_HOME", root.join("home"))
            .env("COMPOSER_DISABLE_NETWORK", "1")
            .env_remove("COMPOSER")
            .env_remove("COMPOSER_VENDOR_DIR")
            .env("PATH", root.join("no-tools"))
            .env("TZ", "UTC")
            .args([
                "composer",
                "install",
                "--no-progress",
                "--no-cache",
                "--no-plugins",
                "--no-scripts",
                "--no-interaction",
            ])
            .output()
            .unwrap();
        let package = cwd.join("vendor/test/library");
        assert_eq!(result.status.success(), success, "{name}: {result:?}");
        assert_eq!(package.exists(), success, "{name}: {result:?}");
        if !success {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("ZIP extraction failed"),
                "{name}: {result:?}"
            );
        }
        package
    };
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .last_modified_time(DateTime::from_date_and_time(2021, 1, 2, 3, 4, 4).unwrap())
        .unix_permissions(0o751)
        .compression_method(CompressionMethod::Stored);
    writer.start_file("pkg/sub/tool", options).unwrap();
    writer.write_all(b"stored payload").unwrap();
    writer.add_directory("pkg/empty", options).unwrap();
    writer.add_symlink("pkg/link", "sub/tool", options).unwrap();
    writer
        .add_symlink("pkg/sub/optional", "../generated", options)
        .unwrap();
    for (file, method) in [
        ("deflate", CompressionMethod::Deflated),
        ("bzip2", CompressionMethod::Bzip2),
    ] {
        writer
            .start_file(
                format!("pkg/{file}"),
                options.compression_method(method).large_file(true),
            )
            .unwrap();
        writer.write_all(&b"compressed\0".repeat(2000)).unwrap();
    }
    let mut bytes = writer.finish().unwrap().into_inner();
    let package = install("valid", &bytes, true);
    assert_eq!(
        fs::read_link(package.join("link")).unwrap(),
        std::path::Path::new("sub/tool")
    );
    assert_eq!(fs::read(package.join("link")).unwrap(), b"stored payload");
    assert_eq!(
        fs::read_link(package.join("sub/optional")).unwrap(),
        std::path::Path::new("../generated")
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        fs::symlink_metadata(package.join("link"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o751
    );
    let file = fs::metadata(package.join("sub/tool")).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o751);
    assert_eq!(
        file.modified().unwrap(),
        UNIX_EPOCH + Duration::from_secs(1609556644)
    );
    assert!(package.join("empty").is_dir());
    for file in ["deflate", "bzip2"] {
        assert_eq!(
            fs::read(package.join(file)).unwrap(),
            b"compressed\0".repeat(2000)
        );
    }
    // Only the outermost directory is stripped, even with one child.
    let mut nested = ZipWriter::new(Cursor::new(Vec::new()));
    nested.start_file("one/two/a", options).unwrap();
    nested.write_all(b"x").unwrap();
    let pkg = install("nested", &nested.finish().unwrap().into_inner(), true);
    assert_eq!(fs::read(pkg.join("two/a")).unwrap(), b"x");

    let mut internal = ZipWriter::new(Cursor::new(Vec::new()));
    internal.start_file("pkg/sub/../a", options).unwrap();
    internal.write_all(b"kept").unwrap();
    internal.add_symlink("pkg/link", "sub/a", options).unwrap();
    let pkg = install("internal", &internal.finish().unwrap().into_inner(), true);
    assert_eq!(
        fs::read_link(pkg.join("link")).unwrap(),
        std::path::Path::new("sub/a")
    );
    assert_eq!(fs::read(pkg.join("sub/a")).unwrap(), b"kept");
    assert!(!pkg.join("a").exists());

    let empty = ZipWriter::new(Cursor::new(Vec::new()));
    install("empty", &empty.finish().unwrap().into_inner(), false);
    let mut shared = ZipWriter::new(Cursor::new(Vec::new()));
    shared.start_file("first", options).unwrap();
    shared.write_all(b"one copy").unwrap();
    shared.shallow_copy_file("first", "other").unwrap();
    install("overlap", &shared.finish().unwrap().into_inner(), false);
    install("truncated", &bytes[..bytes.len() - 22], false);
    let pos = bytes
        .windows(b"stored payload".len())
        .position(|v| v == b"stored payload")
        .unwrap();
    bytes[pos] ^= 1;
    install("bad-crc", &bytes, false);

    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("../outside", options).unwrap();
    writer.write_all(b"unexpected").unwrap();
    install("parent", &writer.finish().unwrap().into_inner(), false);

    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink("pkg/link", "../outside", options)
        .unwrap();
    install("bad-link", &writer.finish().unwrap().into_inner(), false);
}
