//! Composer archive and install must work without system tar or bzip2.
use serde_json::json;
use std::fs;
use std::process::Command;

#[test]
fn tar_bz2_round_trip_and_truncated_trailer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let composer = |dir: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_php-rs"))
            .current_dir(root.join(dir))
            .env("HOME", root)
            .env("COMPOSER_HOME", root.join("home"))
            .env("COMPOSER_DISABLE_NETWORK", "1")
            .env_remove("COMPOSER")
            .env_remove("COMPOSER_VENDOR_DIR")
            .env("PATH", root.join("empty"))
            .arg("composer")
            .args(args)
            .args([
                "--no-cache",
                "--no-plugins",
                "--no-scripts",
                "--no-interaction",
            ])
            .output()
            .unwrap()
    };
    for dir in ["src", "project", "truncated", "empty"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let manifest = json!({
        "name":"example/library", "version":"1.0.0", "repositories":[{"packagist.org":false}]
    });
    fs::write(root.join("src/composer.json"), manifest.to_string()).unwrap();
    fs::write(root.join("src/payload"), b"abc\0xyz").unwrap();
    let output = composer(
        "src",
        &["archive", "--format=tar.bz2", "--dir=..", "--file=pkg"],
    );
    assert!(output.status.success(), "{output:?}");
    let archive = root.join("pkg.tar.bz2");
    let mut bytes = fs::read(&archive).unwrap();
    assert!(bytes.starts_with(b"BZh9"));
    let project = json!({
        "name":"example/project", "version":"1.0.0",
        "repositories":[{"type":"package","package":{
            "name":"example/library","version":"1.0.0",
            "dist":{"type":"tar","url":url::Url::from_file_path(&archive).unwrap().as_str()}
        }},{"packagist.org":false}],
        "require":{"example/library":"1.0.0"}
    });
    for dir in ["project", "truncated"] {
        fs::write(root.join(dir).join("composer.json"), project.to_string()).unwrap();
    }
    let install = ["install", "--no-progress"];
    let output = composer("project", &install);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read(root.join("project/vendor/example/library/payload")).unwrap(),
        b"abc\0xyz"
    );
    bytes.truncate(bytes.len() - 3);
    fs::write(&archive, bytes).unwrap();
    let output = composer("truncated", &install);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("tar.bz2 extraction failed"),
        "{output:?}"
    );
    assert!(
        !root
            .join("truncated/vendor/example/library/payload")
            .exists()
    );
}
