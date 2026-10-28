<?php
// requires: gd

// gd_info
$info = gd_info();
var_dump($info["GD Version"]);
var_dump($info["FreeType Support"]);
var_dump($info["GIF Read Support"]);
var_dump($info["PNG Support"]);
var_dump(imagetypes());

// Palette image creation and dimensions
$im = imagecreate(100, 50);
var_dump(imagesx($im), imagesy($im), imageistruecolor($im));

// Color allocation and manipulation
$black = imagecolorallocate($im, 0, 0, 0);
$red = imagecolorallocate($im, 255, 0, 0);
$semi_blue = imagecolorallocatealpha($im, 0, 0, 255, 64);
var_dump($black, $red, $semi_blue);
var_dump(imagecolorstotal($im));

// Color querying
var_dump(imagecolorat($im, 0, 0));
var_dump(imagecolorsforindex($im, $red));
var_dump(imagecolorsforindex($im, $semi_blue));
var_dump(imagecolorclosest($im, 250, 5, 5));
var_dump(imagecolorclosestalpha($im, 0, 0, 250, 60));
var_dump(imagecolorexact($im, 255, 0, 0));
var_dump(imagecolorexactalpha($im, 0, 0, 255, 64));
var_dump(imagecolorresolve($im, 0, 255, 0));
var_dump(imagecolorstotal($im));

// Color modifying and transparent
imagecolorset($im, $red, 200, 10, 10, 0);
var_dump(imagecolorsforindex($im, $red));
var_dump(imagecolortransparent($im));
imagecolortransparent($im, $black);
var_dump(imagecolortransparent($im));

// Interlace
var_dump(imageinterlace($im));
var_dump(imageinterlace($im, true));
var_dump(imageinterlace($im));

// Resolution
var_dump(imageresolution($im));
var_dump(imageresolution($im, 300, 300));
var_dump(imageresolution($im));

// Palette copy
$im2 = imagecreate(10, 10);
imagepalettecopy($im2, $im);
var_dump(imagecolorstotal($im2));

// Truecolor image creation
$tc = imagecreatetruecolor(80, 40);
var_dump(imagesx($tc), imagesy($tc), imageistruecolor($tc));
var_dump(imagealphablending($tc, false));
var_dump(imagesavealpha($tc, true));
var_dump(imageantialias($tc, true));

// Conversion palette <-> truecolor
var_dump(imagetruecolortopalette($tc, false, 8));
var_dump(imageistruecolor($tc));
var_dump(imagepalettetotruecolor($tc));
var_dump(imageistruecolor($tc));

// Deprecated imagedestroy
var_dump(imagedestroy($im));
