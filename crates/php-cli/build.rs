use std::env;
use std::path::Path;
use std::process::Command;

fn output_line(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let line = text.trim_end_matches(['\r', '\n']);
    (!line.is_empty() && !line.contains(['\r', '\n'])).then(|| line.to_owned())
}

fn build_time() -> Option<String> {
    let mut date = Command::new("date");
    date.arg("-u");
    if let Ok(epoch) = env::var("SOURCE_DATE_EPOCH") {
        let epoch = epoch.parse::<u64>().ok()?.to_string();
        if cfg!(target_os = "linux") {
            date.arg("-d").arg(format!("@{epoch}"));
        } else {
            date.arg("-r").arg(epoch);
        }
    }
    output_line(date.arg("+%Y-%m-%dT%H:%M:%SZ"))
}

fn git_commit() -> Option<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .ok()?;
    let git = |args: &[&str]| output_line(Command::new("git").current_dir(&root).args(args));
    let top = git(&["rev-parse", "--show-toplevel"])?;
    if Path::new(&top) != root {
        return None;
    }

    let branch = git(&["symbolic-ref", "--quiet", "HEAD"]);
    for name in ["HEAD", "packed-refs"].into_iter().chain(branch.as_deref()) {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", name]) {
            let path = Path::new(&path);
            // A packed branch can acquire a loose ref on the next commit.
            let watch = if path.exists() {
                Some(path)
            } else if branch.as_deref() == Some(name) {
                path.ancestors().find(|parent| parent.is_dir())
            } else {
                None
            };
            if let Some(watch) = watch {
                println!("cargo:rerun-if-changed={}", watch.display());
            }
        }
    }
    git(&["rev-parse", "--short=8", "HEAD"])
}

/// Whether the build has the default features and no opt-in extension.
/// Every `ext-*` feature outside the manifest's `default` list is opt-in.
fn has_default_registry() -> bool {
    let manifest = include_str!("Cargo.toml");
    let (_, list) = manifest
        .split_once("\ndefault = [")
        .expect("default feature list");
    let (list, _) = list.split_once(']').expect("end of default feature list");
    let defaults: Vec<String> = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|name| format!("CARGO_FEATURE_{}", name.to_uppercase().replace('-', "_")))
        .collect();
    env::var_os("CARGO_FEATURE_DEFAULT").is_some()
        && !env::vars_os().any(|(key, _)| {
            let key = key.to_string_lossy();
            key.starts_with("CARGO_FEATURE_EXT_") && !defaults.iter().any(|d| *d == key)
        })
}

fn main() {
    // Registry snapshots in the compat tests describe the default module set.
    println!("cargo:rustc-check-cfg=cfg(default_registry)");
    if has_default_registry() {
        println!("cargo:rustc-cfg=default_registry");
    }
    // libc's Apple bindings request libiconv even when no iconv function is
    // used. Keep only the dylibs that supply symbols to the native binaries.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-dead_strip_dylibs");
    }
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    let rustc =
        env::var_os("RUSTC").and_then(|binary| output_line(Command::new(binary).arg("--version")));
    for (key, value) in [
        ("PHPRS_RUSTC_VERSION", rustc),
        ("PHPRS_BUILD_TIME", build_time()),
        ("PHPRS_GIT_COMMIT", git_commit()),
    ] {
        println!(
            "cargo:rustc-env={key}={}",
            value.as_deref().unwrap_or("unknown")
        );
    }
}
