<?php
// exif_read_data on the shipped fixtures: FILE/COMPUTED sections, tag values,
// MakerNote sub-IFDs, and the warning text a corrupt file produces.
$base = __DIR__;
foreach (['image007.jpg', 'image018.tiff', 'float_cast_overflow.tiff'] as $f) {
    echo "== $f\n";
    var_dump(exif_read_data("$base/$f"));
}

echo "== nokia.jpg MakerNote\n";
$info = exif_read_data("$base/nokia.jpg");
var_dump($info['SectionsFound'], $info['MakerNote'], $info['Make']);

echo "== padding repair\n";
$w = $h = 42;
var_dump(strlen(exif_thumbnail("$base/nokia.jpg", $w, $h)), $w > 0, $h > 0);

echo "== corrupt files\n";
var_dump(exif_read_data("$base/bug76557.jpg"));
var_dump(exif_read_data("$base/bug54002_1.jpg"));
