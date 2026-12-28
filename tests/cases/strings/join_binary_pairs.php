<?php
declare(strict_types=1);

function joinPair(string $glue, array $parts): string {
    return bin2hex(implode($glue, $parts));
}

for ($i = 0; $i < 120; ++$i) {
    joinPair("\0", ['x', 'y']);
}
foreach (['', "\0", 'β', "\xff|\0", str_repeat(':', 65)] as $glue) {
    foreach ([0, 1, 61, 62, 63, 64, 65, 128] as $length) {
        $a = str_repeat("\xff", $length);
        $b = str_repeat("π\0", 40);
        foreach ([[$a, $b], [$b, $a], [$a, $a], ['', $a]] as [$left, $right]) {
            $parts = [2 => 'skip', 'l' => $left, 7 => null, 'r' => $right];
            unset($parts[2], $parts[7]);
            var_dump(joinPair($glue, $parts), joinPair($glue, [$left, $right]));
        }
    }
}
$ref = 'a';
$parts = [&$ref, 'end'];
foreach (['', "é\0", 42, false] as $ref) {
    var_dump(joinPair('|', $parts));
}
var_dump(joinPair(':', ['begin', new class {
    public function __toString(): string {
        echo "converted\n";
        return 'end';
    }
}]));
