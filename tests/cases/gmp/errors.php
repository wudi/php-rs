<?php
// argument validation: types, order, strict types
function t($label, $f) {
    try { $r = $f(); echo $label, " => ", is_object($r) ? "GMP:" . gmp_strval($r) : var_export($r, true), "\n"; }
    catch (Throwable $e) { echo $label, " => ", get_class($e), ": ", $e->getMessage(), "\n"; }
}
t("array", fn() => gmp_add([], 1));
t("array arg2", fn() => gmp_add(1, []));
t("both arrays", fn() => gmp_add([], []));
t("null", fn() => gmp_add(null, 1));
t("bool", fn() => gmp_add(true, 2));
t("float", fn() => gmp_add(1.9, 2));
t("string float", fn() => gmp_add("1e3", 0));
t("powm exp negative", fn() => gmp_powm(2, gmp_init(-1), 5));
t("powm arg2 array", fn() => gmp_powm(1, [], 5));
t("powm arg3 array", fn() => gmp_powm(1, 2, []));
t("pow arg2 negative", fn() => gmp_pow(2, -1));
t("fact negative", fn() => gmp_fact(-1));
t("sqrt negative", fn() => gmp_sqrt(-1));
t("sqrtrem negative", fn() => gmp_sqrtrem(-1));
t("root negative", fn() => gmp_root(-8, 3));
t("div mode bad", fn() => gmp_div_q(10, 3, 7));
t("strval base bad", fn() => gmp_strval(10, 100));
t("import size 0", fn() => gmp_import("ab", 0));
t("import order", fn() => gmp_import("ab", 1, GMP_LSW_FIRST | GMP_MSW_FIRST));
t("testbit negative", fn() => gmp_testbit(10, -1));
t("scan start negative", fn() => gmp_scan0(10, -1));
t("binomial k negative", fn() => gmp_binomial(5, -1));
t("random_range", fn() => gmp_random_range(5, 1));
t("random_bits", fn() => gmp_random_bits(-1));
