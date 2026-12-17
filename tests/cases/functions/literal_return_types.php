<?php
function i(): int { return 7; }
function f(): float { return 7.5; }
function s(): string { return 'ok'; }
function b(): bool { return true; }
function n(): ?int { return null; }

echo i(), "\n", f(), "\n", s(), "\n", (int) b(), "\n", var_export(n(), true), "\n";

// These remain runtime-checked: int-to-float requires coercion, and an
// invalid literal must still raise the normal return TypeError.
function widened(): float { return 7; }
function invalid(): int { return 'nope'; }
echo gettype(widened()), "\n";
try {
    invalid();
} catch (TypeError $e) {
    echo get_class($e), "\n";
}

// Strict mode must still reject a coercible literal of the wrong type.
eval('declare(strict_types=1); function strict_literal_checks(): int { return 1.5; }');
try {
    strict_literal_checks();
} catch (TypeError $e) {
    echo "strict-closure\n";
}

function missing_return(): int {}
try {
    missing_return();
} catch (TypeError $e) {
    echo "implicit-type-error\n";
}

function only_true(): true { return true; }
function only_false(): false { return false; }
echo (only_true() ? "true" : "not-true"), "\n";
echo (only_false() ? "not-false" : "false"), "\n";

function &cleanup_ref(int &$value): int {
    try {
        return $value;
    } finally {
        $value = "changed";
    }
}
$cleanup_value = 1;
try {
    $cleanup_result =& cleanup_ref($cleanup_value);
    echo "cleanup-ok\n";
} catch (TypeError $e) {
    echo "cleanup-type-error\n";
}

class LiteralParent {
    public function value(): int { return 3; }
}
class LiteralChild extends LiteralParent {
    public function value(): int { return 4; }
}
$method = new ReflectionMethod(LiteralChild::class, 'value');
echo $method->getReturnType(), "\n", (new LiteralChild)->value(), "\n";

// Warm both direct and string call caches. Only the exact literal can
// omit verification. Conversion and TypeError must also run on cache hits.
function int_as_string(): string { return 1; }
function string_as_int(): int { return '3'; }
foreach (['i', 'widened', 'int_as_string', 'string_as_int', 'invalid'] as $name) {
    for ($step = 0; $step < 3; ++$step) {
        try {
            var_dump($name());
        } catch (TypeError $error) {
            echo $error->getMessage(), "\n";
        }
    }
}
for ($step = 0; $step < 3; ++$step) {
    var_dump(i(), widened(), int_as_string(), string_as_int());
    try {
        invalid();
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
