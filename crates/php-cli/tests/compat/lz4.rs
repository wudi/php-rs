//! Observations from PHP 8.5 with the lz4 extension under -n.

#[test]
fn errors() {
    super::Case::new("lz4/errors.php", r#"<?php
var_dump(lz4_compress('hello', 13));
var_dump(lz4_compress(123));
var_dump(lz4_uncompress(''));
var_dump(lz4_uncompress(lz4_compress('')));
var_dump(lz4_uncompress_raw('x', 0));
"#)
        .check(r#"
Warning: lz4_compress: compression level (13) must be within 1..12 in Standard input code on line 2
string(0) ""

Warning: lz4_compress : expects parameter to be string. in Standard input code on line 3
bool(false)

Warning: lz4_uncompress : data error in Standard input code on line 4
bool(false)

Warning: lz4_uncompress : data error in Standard input code on line 5
bool(false)

Warning: lz4_uncompress_raw : max_size parameter is required and must be positive in Standard input code on line 6
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn frames() {
    super::Case::new("lz4/frames.php", r#"<?php
$plain = "A small string to compress\n";
$frame = lz4_compress_frame($plain, 6, LZ4_BLOCK_SIZE_256KB, LZ4_CHECKSUM_FRAME | LZ4_CHECKSUM_BLOCK);
var_dump(lz4_uncompress_frame($frame) === $plain);
var_dump(bin2hex(substr($frame, 0, 6)));

var_dump(@lz4_uncompress_frame(base64_decode('BCJNGGhACwCAAACAZQ==')));
var_dump(@lz4_uncompress(pack('V', 0x7ffffffe) . "\x00\x00\x00\x00"));
var_dump(lz4_compress_raw($plain, 999) === false);
?>
"#)
        .check(r#"bool(true)
string(12) "04224d187c40"
bool(false)
bool(false)

Warning: lz4_compress_raw: compression level (999) must be within 1..12 in Standard input code on line 9
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn roundtrip() {
    super::Case::new("lz4/roundtrip.php", r#"<?php
$small = "A small string to compress\n";
$packed = lz4_compress($small);
var_dump(bin2hex($packed));
var_dump(lz4_uncompress($packed) === $small);
var_dump(bin2hex(lz4_compress('')));
var_dump(bin2hex(lz4_compress_raw('Hello, World!')));
var_dump(lz4_uncompress_raw(lz4_compress_raw('Hello, World!'), 13));

$frame = lz4_compress_frame($small);
var_dump(bin2hex($frame));
var_dump(lz4_uncompress_frame($frame) === $small);
var_dump(lz4_uncompress_frame(lz4_compress_frame('')) === '');

$extra = lz4_compress('hello world hello world', 0, 'PRE');
var_dump(lz4_uncompress($extra, 23, 3));

var_dump(LZ4_CLEVEL_MIN, LZ4_CLEVEL_MAX, LZ4_CHECKSUM_FRAME, LZ4_BLOCK_SIZE_64KB);
"#)
        .check(r#"string(66) "1b000000f00c4120736d616c6c20737472696e6720746f20636f6d70726573730a"
bool(true)
string(10) "0000000000"
string(28) "d048656c6c6f2c20576f726c6421"
string(13) "Hello, World!"
string(100) "04224d1868401b00000000000000fa1b0000804120736d616c6c20737472696e6720746f20636f6d70726573730a00000000"
bool(true)
bool(true)
string(23) "hello world hello world"
int(2)
int(12)
int(1)
int(4)
"#.as_bytes(), 0);
}
