<?php
function translateFixed(string $text): string {
    return strtr($text, "A\0\xffA", "x!\0Z");
}
for ($i = 0; $i < 150; ++$i) {
    translateFixed("A\0\xff");
}
foreach (range(0, 20) as $n) {
    $plain = str_repeat('.', $n);
    $out = translateFixed($plain);
    for ($i = 0; $i < $n; ++$i) {
        $text = $plain;
        $text[$i] = "A\0\xff"[$i % 3];
        $copy = translateFixed($text);
        $copy[$i] = '!';
        $out .= $text . $copy . translateFixed($text);
    }
    echo $n, ' ', sha1($out), "\n";
}
