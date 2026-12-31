#[test]
fn jpc_jp2() {
    super::Case::new("image/jpc_jp2.php", r#"<?php
// php_getimagetype dispatches JPC to php_handle_jpc and JP2 to php_handle_jp2.
// The JP2 handler skips the codestream's first three bytes, so this wrapper
// finds no SIZ marker; each failure warns through php_error_docref.

// SOC, SIZ, Lsiz/Rsiz, Xsiz/Ysiz, the 24 skipped bytes, Csiz, then one
// (Ssiz, XRsiz, YRsiz) triple per component.
$siz = pack('nn', 41, 0) . pack('NN', 5, 3) . str_repeat("\x00", 24)
    . pack('n', 3) . "\x07\x01\x01" . "\x08\x01\x01" . "\x08\x02\x02";
$jpc = "\xFF\x4F\xFF\x51" . $siz;
var_dump(getimagesize('data://application/octet-stream;base64,' . base64_encode($jpc)));

$box = pack('N', strlen($jpc) + 11) . 'jp2c' . "\x00\x00\x00" . $jpc;
$jp2 = "\x00\x00\x00\x0CjP  \r\n\x87\n" . $box;
var_dump(getimagesize('data://application/octet-stream;base64,' . base64_encode($jp2)));
"#)
        .check(r#"array(9) {
  [0]=>
  int(5)
  [1]=>
  int(3)
  [2]=>
  int(9)
  [3]=>
  string(20) "width="5" height="3""
  ["bits"]=>
  int(9)
  ["channels"]=>
  int(3)
  ["mime"]=>
  string(24) "application/octet-stream"
  ["width_unit"]=>
  string(2) "px"
  ["height_unit"]=>
  string(2) "px"
}

Warning: getimagesize(): JPEG2000 codestream corrupt(Expected SIZ marker not found after SOC) in Standard input code on line 15

Warning: getimagesize(): JP2 file has no codestreams at root level in Standard input code on line 15
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-libxml")]
#[test]
fn svg() {
    super::Case::new(
        "image/svg.php",
        r#"<?php
// requires: exif libxml

var_dump(IMAGETYPE_COUNT > IMAGETYPE_SVG);
var_dump(image_type_to_extension(IMAGETYPE_SVG, false));
var_dump(image_type_to_mime_type(IMAGETYPE_SVG));

foreach ([
    '<?xml version="1.0"?><!-- <svg/> --><p:SVG xmlns:p="urn:test" width="4cm" height="8">',
    '<svg width="&#49;px" height="4294967295"/>',
    '<svg width="1.5px" height="2"/>',
    '<svg width="1" height="2" width="3"/>',
    '<svg width="1" height="2"></wrong>',
    '<p:svg width="1" height="2"/>',
    '<!DOCTYPE svg [<!ENTITY size "32px">]><svg width="&size;" height="2"/>',
    '<!DOCTYPE svg [<!ATTLIST svg width CDATA "3">]><svg height="2"/>',
] as $xml) {
    var_dump(getimagesizefromstring($xml, $info), $info);
}

$path = tempnam(sys_get_temp_dir(), 'svg');
file_put_contents($path, '<svg width="16" height="32mm"/>');
var_dump(exif_imagetype($path), getimagesize($path));
unlink($path);
"#,
    )
    .check(
        r#"bool(true)
string(3) "svg"
string(13) "image/svg+xml"
array(6) {
  [0]=>
  int(4)
  [1]=>
  int(8)
  [2]=>
  int(21)
  ["mime"]=>
  string(13) "image/svg+xml"
  ["width_unit"]=>
  string(2) "cm"
  ["height_unit"]=>
  string(2) "px"
}
array(0) {
}
array(7) {
  [0]=>
  int(1)
  [1]=>
  int(4294967295)
  [2]=>
  int(21)
  [3]=>
  string(21) "width="1" height="-1""
  ["mime"]=>
  string(13) "image/svg+xml"
  ["width_unit"]=>
  string(2) "px"
  ["height_unit"]=>
  string(2) "px"
}
array(0) {
}
bool(false)
array(0) {
}
bool(false)
array(0) {
}
bool(false)
array(0) {
}
bool(false)
array(0) {
}
array(7) {
  [0]=>
  int(32)
  [1]=>
  int(2)
  [2]=>
  int(21)
  [3]=>
  string(21) "width="32" height="2""
  ["mime"]=>
  string(13) "image/svg+xml"
  ["width_unit"]=>
  string(2) "px"
  ["height_unit"]=>
  string(2) "px"
}
array(0) {
}
array(7) {
  [0]=>
  int(3)
  [1]=>
  int(2)
  [2]=>
  int(21)
  [3]=>
  string(20) "width="3" height="2""
  ["mime"]=>
  string(13) "image/svg+xml"
  ["width_unit"]=>
  string(2) "px"
  ["height_unit"]=>
  string(2) "px"
}
array(0) {
}
int(21)
array(6) {
  [0]=>
  int(16)
  [1]=>
  int(32)
  [2]=>
  int(21)
  ["mime"]=>
  string(13) "image/svg+xml"
  ["width_unit"]=>
  string(2) "px"
  ["height_unit"]=>
  string(2) "mm"
}
"#
        .as_bytes(),
        0,
    );
}
