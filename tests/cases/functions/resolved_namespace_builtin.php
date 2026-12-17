<?php
// A namespaced call first probes the namespace and then falls back to the
// global builtin.  Keep this hot loop here so the resolved-call fast path is
// exercised without changing observable fallback or shadowing semantics.
namespace Perf\Probe;

$values = ["12", "12.5", "nope", 7, null, true];
$counts = [0, 0];
for ($i = 0; $i < 2000; $i++) {
    foreach ($values as $value) {
        $counts[(int) is_numeric($value)]++;
    }
}
echo $counts[0], ":", $counts[1], "\n";

namespace Perf\Shadow;
function is_numeric($value) { return "shadow"; }
echo is_numeric("12"), "\n";
