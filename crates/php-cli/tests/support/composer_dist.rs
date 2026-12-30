//! Local package fixture with no external extraction tools or network.
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn install(
    root: &Path,
    name: &str,
    kind: &str,
    extension: &str,
    bytes: &[u8],
    error: Option<&str>,
) -> PathBuf {
    let archive = root.join(format!("dist.{extension}"));
    let project = json!({
        "name":"test/project", "version":"1.0.0",
        "repositories":[{"type":"package","package":{
            "name":"test/library","version":"1.0.0",
            "dist":{"type":kind,"url":url::Url::from_file_path(&archive).unwrap().as_str()}
        }},{"packagist.org":false}],
        "require":{"test/library":"1.0.0"}
    });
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
    let success = error.is_none();
    assert_eq!(result.status.success(), success, "{name}: {result:?}");
    assert_eq!(package.exists(), success, "{name}: {result:?}");
    if let Some(error) = error {
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(error),
            "{name}: {result:?}"
        );
    }
    package
}
