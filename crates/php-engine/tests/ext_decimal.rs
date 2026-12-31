#![cfg(feature = "ext-decimal")]

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn decimal_value_arithmetic_and_rational() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('decimal'));
        var_dump((string) Decimal\Decimal::valueOf("1.2300"));
        var_dump((string) Decimal\Decimal::valueOf("0.1")->add("0.2"));
        var_dump((string) Decimal\Rational::valueOf("1.5"));
        var_dump(Decimal\Decimal::valueOf("2")->precision());
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("1.2300"), "{out}");
    assert!(out.contains("0.3"), "{out}");
    assert!(out.contains("3/2"), "{out}");
    assert!(out.contains("int(34)"), "{out}");
}

#[test]
fn decimal_errors_and_specials() {
    let out = run_php(
        r#"<?php
        var_dump((string) Decimal\Decimal::valueOf(NAN));
        var_dump((string) Decimal\Decimal::valueOf(INF));
        try {
            Decimal\Decimal::valueOf("nope");
        } catch (DomainException $e) {
            echo $e->getMessage(), "\n";
        }
        "#,
    );
    assert!(out.contains("NAN"), "{out}");
    assert!(out.contains("INF"), "{out}");
    assert!(out.contains("Failed to parse string as decimal"), "{out}");
}

#[test]
fn decimal_parity_remainder_and_sqrt() {
    let out = run_php(
        r#"<?php
        var_dump(Decimal\Decimal::valueOf("1E+3")->isOdd());
        var_dump((string) Decimal\Decimal::valueOf("1e34")->rem(7));
        var_dump((string) Decimal\Decimal::valueOf(2)->sqrt());
        var_dump((string) Decimal\Decimal::valueOf(-2)->pow(3));
        "#,
    );
    assert!(out.contains("bool(false)"), "{out}");
    assert!(out.contains("4"), "{out}");
    assert!(out.contains("1.414213562373095048801688724209698"), "{out}");
    assert!(out.contains("-8"), "{out}");
}
