//! Observations from PHP 8.5 with the LZF 1.7.1 extension under -n.

#[test]
fn encoding() {
    super::Case::new(
        "lzf/encoding.php",
        r#"<?php
// The encoding matches the liblzf copy bundled with PECL LZF.
echo base64_encode(lzf_compress("This is test of LZF extension")), "\n";

$words = ['alpha', 'beta', 'gamma', 'delta', 'epsilon', 'zeta', 'eta', 'theta'];
$text = '';
$binary = '';
$seed = 12345;
for ($i = 0; $i < 20000; $i++) {
    $seed = ($seed * 1103515245 + 12345) & 0x7fffffff;
    $text .= $words[($seed >> 8) % 8] . ' ' . (($seed >> 12) % 50) . "\n";
    $binary .= chr(($seed >> 16) & 0xff);
}

$inputs = [
    'a', 'ab', 'abc', 'aaaa', 'aaaaa', str_repeat('x', 32), str_repeat('x', 33),
    str_repeat('abcabcabd', 500), str_repeat("\0", 5000), $text, $binary,
    substr($binary, 0, 9000) . substr($binary, 0, 9000),
];
foreach ($inputs as $input) {
    $packed = lzf_compress($input);
    echo strlen($packed), ' ', md5($packed), ' ', (int) (lzf_decompress($packed) === $input), "\n";
}
// Every tail length around the match-length boundaries.
$digest = '';
for ($n = 1; $n <= 600; $n++) {
    $digest .= lzf_compress(substr($text, 0, $n)) . lzf_compress(str_repeat('q', $n));
}
echo md5($digest), "\n";

function filtered(string $data): string {
    $fp = fopen('php://memory', 'w+');
    $filter = stream_filter_append($fp, 'lzf.compress', STREAM_FILTER_WRITE);
    fwrite($fp, $data);
    stream_filter_remove($filter);
    rewind($fp);
    return stream_get_contents($fp);
}
foreach (["This is test of LZF extension", $text, substr($binary, 0, 70000)] as $input) {
    $out = filtered($input);
    echo strlen($out), ' ', bin2hex(substr($out, 0, 7)), ' ', md5($out), "\n";
}
"#,
    )
    .check(
        r#"BFRoaXMgIAIUdGVzdCBvZiBMWkYgZXh0ZW5zaW9u
2 760f753576f2955b0074758acb4d5fa6 1
3 456b3330b7659caac46d2f439294584b 1
4 9887647ac98ea75eddd5f7e5ddf3f316 1
5 0308d023c9ca961989b7edbc3d3d3ae9 1
5 833a68ddb3edabf1ca4be0b425bd3aad 1
9 c58895245ff9c8a88770eba3d1bf37d1 1
9 11c6924b6cdd50326b846e9b953ee3b2 1
131 aa707a0991d0ede68f5e8b07cfa67d85 1
63 1fe786aa5d4ba9d83c7b906d627fd3ce 1
66438 02dcd7dcf78503f9cdce4f45bac26558 1
20616 f622b861d46a8a1a43f311404b3402b0 1
18553 85a16b25876412f606b6d46e3cb5edf5 1
02bc60ea5d6d18c3ba11d68333a6bc96
34 5a5600001d5468 af9f5d4dae370423eb4b958cb5eccfe7
66733 5a560163bcffff 3f85a14e68be828b66d79e4fa7d3426f
20005 5a56004e20dc04 2c3485e25d22cb48120bed4cc4b927a5
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::Case::new("lzf/errors.php", r#"<?php
var_dump(lzf_decompress(''));
var_dump(lzf_decompress('not compressed'));
"#)
        .check(r#"
Warning: lzf_decompress LZF decompression failed, compressed data corrupted in Standard input code on line 2
bool(false)

Warning: lzf_decompress LZF decompression failed, compressed data corrupted in Standard input code on line 3
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn roundtrip() {
    super::Case::new(
        "lzf/roundtrip.php",
        r#"<?php
$plain = 'This is test of LZF extension';
$packed = lzf_compress($plain);
var_dump(lzf_decompress($packed) === $plain);
var_dump(lzf_decompress(lzf_compress('hello world hello world')) === 'hello world hello world');
var_dump(bin2hex(lzf_compress('abc')));
var_dump(lzf_compress(''));
var_dump(lzf_optimized_for());
"#,
    )
    .check(
        r#"bool(true)
bool(true)
string(8) "02616263"
bool(false)
int(1)
"#
        .as_bytes(),
        0,
    );
}
