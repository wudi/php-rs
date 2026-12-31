#[test]
fn stringable_early_binding() {
    super::Case::new(
        "classes/stringable_early_binding.php",
        r#"<?php

// Classes and interfaces declaring `__toString()` implicitly implement
// `Stringable`, which disables compile-time early binding (allowing polyfill
// patterns like nikic/php-parser's `TokenPolyfill.php`). Traits remain
// early-bound because they cannot implement interfaces.

$dir = sys_get_temp_dir() . '/phprs_stringable_eb_' . getmypid();
@mkdir($dir, 0777, true);

// 1. Conditional polyfill + early return + fallback class with __toString()
$f1 = "$dir/polyfill.php";
file_put_contents($f1, <<<'PHP'
<?php
if (true) {
    class PolyfillDemo {
        public const WHICH = 'branch';
    }
    return;
}
class PolyfillDemo {
    public const WHICH = 'fallback';
    public function __toString(): string {
        return 'fallback';
    }
}
PHP
);
require $f1;
var_dump(PolyfillDemo::WHICH);

// 2. Class declaring __toString() (case-insensitive) is NOT early-bound
$f2 = "$dir/cls.php";
file_put_contents($f2, <<<'PHP'
<?php
var_dump(class_exists('LateStrClass', false));
class LateStrClass {
    public function __TOSTRING(): string { return 'ok'; }
}
var_dump(class_exists('LateStrClass', false), (new LateStrClass()) instanceof Stringable);
PHP
);
require $f2;

// 3. Interface declaring __toString() is NOT early-bound
$f3 = "$dir/iface.php";
file_put_contents($f3, <<<'PHP'
<?php
var_dump(interface_exists('LateStrIface', false));
interface LateStrIface {
    public function __toString(): string;
}
var_dump(interface_exists('LateStrIface', false));
PHP
);
require $f3;

// 4. Trait declaring __toString() IS early-bound
$f4 = "$dir/trait.php";
file_put_contents($f4, <<<'PHP'
<?php
var_dump(trait_exists('EarlyStrTrait', false));
trait EarlyStrTrait {
    public function __toString(): string { return 't'; }
}
var_dump(trait_exists('EarlyStrTrait', false));
PHP
);
require $f4;

// 5. Subclass inheriting __toString() without declaring its own IS early-bound
$f5 = "$dir/sub.php";
file_put_contents($f5, <<<'PHP'
<?php
var_dump(class_exists('EarlySubStrClass', false));
class EarlySubStrClass extends LateStrClass {}
var_dump(class_exists('EarlySubStrClass', false), (new EarlySubStrClass()) instanceof Stringable);
PHP
);
require $f5;

foreach ([$f1, $f2, $f3, $f4, $f5] as $f) {
    @unlink($f);
}
@rmdir($dir);
"#,
    )
    .check(
        r#"string(6) "branch"
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
