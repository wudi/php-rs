<?php
declare(strict_types=1);

function replaceBytes(string $s, array $rules): string {
    return bin2hex(strtr($s, $rules));
}

$rules = ['q' => 'old', '!' => "a\0", 'r' => 'gone', "\xff" => '!', "\0" => ''];
unset($rules['q'], $rules['r']);
foreach (["é", "é!", "\xff", "a\0b", "!\xff!\0", str_repeat('x', 80) . "!!"] as $bytes) {
    echo replaceBytes($bytes, $rules), "\n";
}
unset($rules['!']);
foreach (["safe", "\xff", "\0", "\xff\0\xff"] as $bytes) {
    echo replaceBytes($bytes, $rules), "\n";
}
$rules['!'] = "\xff";
echo replaceBytes("!\0\xff!", $rules), "\n";

class RuleText {
    public function __toString(): string {
        echo "converted\n";
        return 'z';
    }
}
$rules["\0"] = new RuleText;
echo replaceBytes("!", $rules), "\n";
echo replaceBytes("\0!\0", $rules), "\n";
