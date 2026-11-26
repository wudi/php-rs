//! `Vm` is `!Send`, and the worker pool's design depends on it: one `Vm` per
//! thread, never moved. There is no stable way to assert a *negative* trait
//! bound inside a crate (that is what `trybuild`/`static_assertions` are for,
//! and this repo adds no dependency for it), so compile the check with
//! `rustc` and require the exact error.
//!
//! If someone ever makes `Vm` `Send`, this test fails and the comment in
//! `src/worker.rs` is stale — that is the point.

use std::path::PathBuf;

const PROGRAM: &str = r#"
fn assert_send<T: Send>() {}
fn main() { assert_send::<php_engine::Vm>(); }
"#;

#[test]
fn vm_is_not_send() {
    // The engine rlib is what the test binary itself linked against.
    // `PROFILE` is a build-script variable, absent here at run time
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let deps = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(profile)
        .join("deps");
    let engine = std::fs::read_dir(&deps)
        .expect("no target/deps: build first")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with("libphp_engine-") && n.ends_with(".rlib")
        })
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .expect("no libphp_engine rlib in target/deps: build first");

    let dir = std::env::temp_dir().join(format!("php-rs-sendcheck-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sendcheck.rs");
    std::fs::write(&src, PROGRAM).unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = std::process::Command::new(rustc)
        .arg("--edition=2024")
        .arg("--extern")
        .arg(format!("php_engine={}", engine.display()))
        .arg("-L")
        .arg(&deps)
        .arg("-o")
        .arg(dir.join("sendcheck"))
        .arg(&src)
        .output()
        .expect("failed to run rustc");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "Vm is Send — the worker pool's premise is gone"
    );
    assert!(
        stderr.contains("E0277") && stderr.contains("cannot be sent between threads safely"),
        "expected a Send-bound error, got:\n{stderr}"
    );
    // and the compiler names the culprit: the Rc-backed zval string
    assert!(
        stderr.contains("Rc<ByteBuffer>") || stderr.contains("ArrayData<176>"),
        "expected the non-Send zval type in the report, got:\n{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
