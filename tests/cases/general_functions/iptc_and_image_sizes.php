<?php
// iptcparse / iptcembed round trip, SWF/SWC/TIFF/ICO image size detection and
// the pageinfo functions.
$tag = "\x1c\x02\x69\x00\x06Tauren";
$tags = $tag . "\x1c\x02\x78\x00\x05Hello";
var_dump(iptcparse($tags));
var_dump(iptcparse('no tags here'));

$file = __DIR__ . '/img_size_probe.jpg';
file_put_contents($file, "\xff\xd8\xff\xe0\x00\x02\xff\xda\x00\x02");
$out = iptcembed($tags, $file);
var_dump(strlen($out) > 60, strpos($out, "\xff\xed") !== false, substr($out, -4) !== '');
unlink($file);

$dir = '/Users/eagle/Sourcecode/php-src/ext/standard/tests/image/';
foreach (['200x100.swf', 'test13pix.swf', '200x100.tiff', '32x256.ico'] as $f) {
    $r = getimagesize($dir . $f);
    echo $f, ': ', is_array($r) ? "{$r[0]}x{$r[1]} type {$r[2]} {$r['mime']}" : 'false', "\n";
}

var_dump(phpversion('standard') === PHP_VERSION);
var_dump(is_int(getmypid()));
var_dump(is_int(getmyuid()) || getmyuid() === false);
var_dump(is_int(getmyinode()) || getmyinode() === false);
var_dump(is_int(getlastmod()) || getlastmod() === false);
