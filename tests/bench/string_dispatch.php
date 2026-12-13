<?php
// iters: 40000
// Each mode consumes the output and checks the corresponding result.
function measureStrings($mode, $n) {
    $s = 'Product::EXAMPLE::2026::region::0042::active';
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'captures') {
        for ($i = 0; $i < $n; ++$i) {
            preg_match('~^(\w+)::(\w+)::(\d+)::(\w+)::(\d+)::(\w+)$~', $s, $m);
            $sum += strlen($m[2]) + count($m);
        }
        $expected = 14;
    } elseif ($mode === 'offsets') {
        for ($i = 0; $i < $n; ++$i) {
            preg_match('~^(\w+)::(\w+)::(\d+)~', $s, $m, PREG_OFFSET_CAPTURE);
            $sum += $m[2][1] + count($m);
        }
        $expected = 13;
    } elseif ($mode === 'split') {
        for ($i = 0; $i < $n; ++$i) {
            $parts = explode('::', $s);
            $sum += count($parts) + strlen($parts[1]);
        }
        $expected = 13;
    } elseif ($mode === 'negative') {
        for ($i = 0; $i < $n; ++$i) {
            $parts = explode('::', $s, -2);
            $sum += count($parts) + strlen($parts[1]);
        }
        $expected = 11;
    } elseif ($mode === 'slice') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += strlen(substr($s, 3, 25));
        }
        $expected = 25;
    } elseif ($mode === 'html' || $mode === 'entities') {
        $input = $mode === 'html' ? 'PRODUCT #12' : 'A & B <"C">';
        $output = $mode === 'html' ? 'PRODUCT #12' : 'A &amp; B &lt;&quot;C&quot;&gt;';
        for ($i = 0; $i < $n; ++$i) {
            $sum += htmlspecialchars($input, ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8') === $output;
        }
        $expected = 1;
    } elseif ($mode === 'case') {
        for ($i = 0; $i < $n; ++$i) {
            $sum += strlen(strtoupper(strtolower($s)));
        }
        $expected = strlen($s);
    } else {
        throw new InvalidArgumentException("Unknown string workload $mode");
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected * $n) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'captures';
for ($i = 0; $i < 20; ++$i) measureStrings($mode, 100);
echo measureStrings($mode, 40000), "\n";
