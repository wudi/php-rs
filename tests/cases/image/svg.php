<?php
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
