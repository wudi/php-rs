<?php
// Hot-path timings for UUID parse, format, compare and generation.
$n = (int)($argv[1] ?? 20000);
if ($n < 1) {
    throw new InvalidArgumentException('Expected a positive iteration count');
}

$id = '1b4e28ba-2fa1-11d2-883f-b9a761bde3fb';
$bin = uuid_parse($id);

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_is_valid($id);
}
$valid = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_parse($id);
}
$parse = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_unparse($bin);
}
$unparse = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_compare($id, $id);
}
$compare = hrtime(true) - $start;

$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_create();
}
$create = hrtime(true) - $start;

$ns = '6ba7b810-9dad-11d1-80b4-00c04fd430c8';
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    uuid_generate_md5($ns, 'www.example.com');
}
$md5 = hrtime(true) - $start;

printf("is_valid_ns/op %.1f\n", $valid / $n);
printf("parse_ns/op %.1f\n", $parse / $n);
printf("unparse_ns/op %.1f\n", $unparse / $n);
printf("compare_ns/op %.1f\n", $compare / $n);
printf("create_ns/op %.1f\n", $create / $n);
printf("md5_ns/op %.1f\n", $md5 / $n);
