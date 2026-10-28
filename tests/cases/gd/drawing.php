<?php
// requires: extension gd

$im = imagecreatetruecolor(50, 50);
$red = imagecolorallocate($im, 255, 0, 0);
$green = imagecolorallocate($im, 0, 255, 0);
$blue = imagecolorallocate($im, 0, 0, 255);
$white = imagecolorallocate($im, 255, 255, 255);

// Pixel
var_dump(imagesetpixel($im, 10, 10, $red));
var_dump(imagecolorat($im, 10, 10) === $red);

// Lines
var_dump(imageline($im, 0, 0, 20, 20, $green));
var_dump(imagedashedline($im, 0, 10, 20, 10, $white));

// Rectangles
var_dump(imagerectangle($im, 5, 5, 25, 25, $blue));
var_dump(imagefilledrectangle($im, 30, 30, 45, 45, $red));

// Ellipse & Arcs
var_dump(imageellipse($im, 25, 25, 10, 10, $green));
var_dump(imagefilledellipse($im, 25, 25, 8, 8, $white));
var_dump(imagearc($im, 25, 25, 20, 20, 0, 90, $blue));
var_dump(imagefilledarc($im, 25, 25, 20, 20, 90, 180, $red, IMG_ARC_PIE));

// Fill
var_dump(imagefilltoborder($im, 32, 32, $red, $white));
var_dump(imagefill($im, 49, 49, $green));

// Polygons
$pts = [10, 10, 20, 10, 15, 20];
var_dump(imagepolygon($im, $pts, $white));
var_dump(imagefilledpolygon($im, $pts, $red));
var_dump(imageopenpolygon($im, $pts, $green));

// Thickness & Clipping
var_dump(imagesetthickness($im, 2));
var_dump(imagegetclip($im));
var_dump(imagesetclip($im, 5, 5, 40, 40));
var_dump(imagegetclip($im));

// Style
var_dump(imagesetstyle($im, [$red, $green, $blue]));

// Brush & Tile
$tile = imagecreatetruecolor(5, 5);
var_dump(imagesettile($im, $tile));
var_dump(imagesetbrush($im, $tile));

// Layer effect
var_dump(imagelayereffect($im, IMG_EFFECT_OVERLAY));

// Color match
$im_tc = imagecreatetruecolor(10, 10);
$im_pal = imagecreate(10, 10);
imagecolorallocate($im_pal, 255, 0, 0);
var_dump(imagecolormatch($im_tc, $im_pal));

// Errors and edge cases
try {
    imagesetstyle($im, []);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagepolygon($im, [1, 2, 3], $red);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagefilledellipse($im, 10, 10, -5, 10, $red);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagecolormatch($im_tc, $im);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}
