//! These inline UTF patterns abort the pinned reference CLI. Verify that
//! php-rs rejects them before matching and continues running the script.

use std::process::Command;

#[test]
fn inline_utf_rejects_byte_matching_before_execution() {
    for mode in ["(*UTF)", "(*UTF8)"] {
        let code = format!(
            r#"var_dump(preg_match_all("/{mode}(.*)\\C/", "\u{{E0}}", $m));
               var_dump(preg_last_error() === PREG_INTERNAL_ERROR);
               var_dump(preg_match("/a/", "a"));"#
        );
        let output = Command::new(env!("CARGO_BIN_EXE_php-rs"))
            .args(["-n", "-r", &code])
            .output()
            .expect("run php-rs");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "\nWarning: preg_match_all(): Compilation failed: using \\C is incompatible with UTF-8 mode \
             in Command line code on line 1\nbool(false)\nbool(true)\nint(1)\n",
            "{mode}"
        );
    }
}
