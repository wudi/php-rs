<?php
function joinedBytes($separator, $parts) {
    return bin2hex(implode($separator, $parts));
}
for ($i = 0; $i < 100; ++$i) {
    joinedBytes("\0", ['', 'a', 'b']);
}
foreach ([0, 1, 122, 123, 124, 125, 126, 127, 128, 129, 256] as $n) {
    $parts = ['left' => '', 9 => 'remove', 4 => str_repeat('x', $n), 'end' => "\xff"];
    unset($parts[9]);
    var_dump(joinedBytes("\0:", $parts), joinedBytes('', $parts));
}
var_dump(joinedBytes('', ['', '']), joinedBytes('::', ['', '', '']));
var_dump(joinedBytes(str_repeat('-', 129), ['x', 'y']));
$text = 'tail';
$parts = ['head', &$text, new class {
    public function __toString(): string {
        echo "convert\n";
        return 'object';
    }
}];
var_dump(joinedBytes('|', $parts));
$text = 'changed';
var_dump(joinedBytes('|', $parts));
