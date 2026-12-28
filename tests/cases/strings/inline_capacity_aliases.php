<?php
function editBytes(string $source, int $n): void {
    $s = substr($source, 0, $n);
    $key = $s;
    $table = [$s => $s];
    $copy = $table;
    $copy[$key][0] = '!';
    $copy[$key] .= "\0Z";
    $s[$n + 2] = 'Q';
    $s .= $s;
    echo $n, ' ', strlen($s), ' ', crc32($s), ' ', crc32($copy[$key]), ' ',
        (int) ($table[$key] === $key), ' ', bin2hex(substr($s, -4)), "\n";
}

$source = str_repeat("A\0\xffz", 33000);
foreach ([1, 7, 8, 9, 15, 16, 17, 40, 41, 16359, 16360, 16361, 65535, 65536, 131073] as $n) {
    editBytes($source, $n);
}

function byteAt(string $s, int $i): string {
    return $s[$i] . $s[strlen($s) - 1];
}

$strings = ["x", "x\0", substr($source, 1, 16360), substr($source, 1, 65539)];
$out = '';
for ($i = 0; $i < 400; $i++) {
    $s = $strings[$i % 4];
    $out .= byteAt($s, $i % strlen($s));
}
echo crc32($out), "\n";
