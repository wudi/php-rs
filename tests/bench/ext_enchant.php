<?php
// Hot-path timings for Enchant PWL check and suggest. Uses a temporary
// personal word list so the host language packs are not required.
$n = (int)($argv[1] ?? 2000);
if ($n < 1) {
    throw new InvalidArgumentException('Expected a positive iteration count');
}

$pwl = tempnam(sys_get_temp_dir(), 'enc');
file_put_contents($pwl, "hello\nworld\nphp\nrust\nspell\n");
$broker = enchant_broker_init();
$dict = enchant_broker_request_pwl_dict($broker, $pwl);
if (!$dict) {
    fwrite(STDERR, "Unable to open PWL dictionary\n");
    exit(1);
}

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    enchant_dict_check($dict, 'hello');
}
$check = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    enchant_dict_check($dict, 'helo');
}
$miss = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    enchant_dict_suggest($dict, 'helo');
}
$suggest = hrtime(true) - $start;

if (!enchant_dict_check($dict, 'hello')) {
    throw new LogicException('Expected hello to be accepted');
}

@unlink($pwl);
@unlink($pwl . '.exc');
printf("check_hit_ns/op %.1f\n", $check / $n);
printf("check_miss_ns/op %.1f\n", $miss / $n);
printf("suggest_ns/op %.1f\n", $suggest / $n);
