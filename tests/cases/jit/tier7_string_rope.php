<?php
// Phase 19: Cranelift Tier-7 Native String Concatenation, `.=`, Rope Interpolation,
// `(string)` Casts, and String-Returning Functions.

// 1. Hot OSR loop building CSV/HTML rows with RopeInit/RopeAdd + AssignOp(Concat)
$out = '';
for ($i = 1; $i <= 200; $i++) {
    $v = $i * 3;
    $ok = ($i % 2 === 0);
    $out .= "row=$i,v=$v,ok=$ok\n";
}
echo "osr_len=", strlen($out), " crc=", crc32($out), "\n";

// 2. Self-concatenation ($s .= $s) + COW isolation ($snap = $s; $s .= '!')
$s = "ab";
$snap = "";
for ($i = 0; $i < 6; $i++) {
    $snap = $s;
    $s .= $s;
}
echo "self_concat_len=", strlen($s), " snap_len=", strlen($snap), " eq=", ($s === $snap . $snap ? 1 : 0), "\n";

// 3. String-returning JIT function with Rope + Concat + (string) cast + float formatting
function format_record(int $id, string $name, float $score, bool $active): string {
    $tag = (string)$id . ':' . $name;
    return "[$tag|score=$score|active=$active]";
}

$records = '';
for ($i = 0; $i < 60; $i++) {
    $records .= format_record($i, "user", $i * 0.25 + 0.5, ($i & 1) === 0) . ";";
}
echo "fn_len=", strlen($records), " fn_crc=", crc32($records), "\n";

// 4. Precision INI sensitivity across PROCESS_JIT
ini_set('precision', '6');
echo "prec6=", format_record(7, "pi", 3.1415926535, true), "\n";
ini_set('precision', '14');
echo "prec14=", format_record(7, "pi", 3.1415926535, true), "\n";

// 5. PHP 8.5 NAN-to-string warning deopt inside hot loop (must emit exact warning & no double-append!)
$nan_buf = "";
for ($i = 0; $i < 40; $i++) {
    $x = ($i === 38) ? NAN : ($i * 1.5);
    $nan_buf .= "[$i:$x]";
}
echo "nan_len=", strlen($nan_buf), " has_nan=", (str_contains($nan_buf, "[38:NAN]") ? 1 : 0), "\n";

// 6. Negative & boundary integers (PHP_INT_MIN, 0, PHP_INT_MAX)
function fmt_int_edge(int $n): string {
    return "n=$n";
}
$edges = [PHP_INT_MIN, -1, 0, 1, PHP_INT_MAX];
for ($i = 0; $i < 30; $i++) {
    $v = fmt_int_edge($edges[$i % 5]);
    if ($i >= 25) {
        echo $v, "\n";
    }
}
