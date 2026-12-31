<?php
// Hot-path timings for APCu store/fetch/inc. Enable the cache on CLI with:
// php-rs -n -d apc.enable_cli=1 tests/bench/ext_apcu.php
$n = (int)($argv[1] ?? 20000);
if ($n < 1) {
    throw new InvalidArgumentException('Expected a positive iteration count');
}
if (!apcu_enabled()) {
    fwrite(STDERR, "APCu is disabled; rerun with -d apc.enable_cli=1\n");
    exit(1);
}

apcu_clear_cache();
$payload = ['id' => 7, 'name' => 'bench', 'flags' => [1, 2, 3]];

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    apcu_store('k' . ($i % 64), $payload);
}
$store = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $row = apcu_fetch('k' . ($i % 64));
}
$fetch = hrtime(true) - $start;
if (($row['id'] ?? null) !== 7) {
    throw new LogicException('Unexpected fetch payload');
}

apcu_store('counter', 0);
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    apcu_inc('counter');
}
$inc = hrtime(true) - $start;
if (apcu_fetch('counter') !== $n) {
    throw new LogicException('Unexpected counter value');
}

printf("store_ns/op %.1f\n", $store / $n);
printf("fetch_ns/op %.1f\n", $fetch / $n);
printf("inc_ns/op %.1f\n", $inc / $n);
