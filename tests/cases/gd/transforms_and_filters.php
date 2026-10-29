<?php
// requires: gd

$src = imagecreatetruecolor(40, 30);
$red = imagecolorallocate($src, 255, 0, 0);
$green = imagecolorallocate($src, 0, 255, 0);
$blue = imagecolorallocate($src, 0, 0, 255);
imagefilledrectangle($src, 0, 0, 19, 29, $red);
imagefilledrectangle($src, 20, 0, 39, 29, $blue);

$dst = imagecreatetruecolor(60, 60);
$white = imagecolorallocate($dst, 255, 255, 255);

var_dump(imagecopy($dst, $src, 0, 0, 0, 0, 40, 30));
var_dump(imagecolorat($dst, 5, 5) === $red);
var_dump(imagecolorat($dst, 25, 5) === $blue);

var_dump(imagecopymerge($dst, $src, 0, 30, 0, 0, 40, 10, 50));
var_dump(imagecopymergegray($dst, $src, 20, 40, 0, 0, 20, 10, 75));

var_dump(imagecopyresized($dst, $src, 40, 0, 0, 0, 20, 20, 40, 30));
var_dump(imagecopyresampled($dst, $src, 40, 20, 0, 0, 20, 20, 40, 30));

// Rotate
$rot = imagerotate($src, 90, $white);
var_dump($rot instanceof GdImage);
var_dump(imagesx($rot), imagesy($rot));
$rot2 = imagerotate($src, 0, $white);
var_dump(imagesx($rot2), imagesy($rot2));

// Crop
$crop = imagecrop($src, ['x' => 5, 'y' => 5, 'width' => 10, 'height' => 10]);
var_dump($crop instanceof GdImage);
var_dump(imagesx($crop), imagesy($crop));
var_dump(imagecrop($src, ['x' => 100, 'y' => 100, 'width' => 10, 'height' => 10]));

// Crop auto
$auto = imagecreatetruecolor(20, 20);
$bg = imagecolorallocate($auto, 0, 0, 0);
imagealphablending($auto, false);
imagesavealpha($auto, true);
$transparent = imagecolorallocatealpha($auto, 0, 0, 0, 127);
imagefilledrectangle($auto, 0, 0, 19, 19, $transparent);
imagefilledrectangle($auto, 5, 5, 14, 14, $red);
imagealphablending($auto, true);
$cropped = imagecropauto($auto, IMG_CROP_TRANSPARENT);
var_dump($cropped instanceof GdImage);
if ($cropped) {
    var_dump(imagesx($cropped), imagesy($cropped));
}

$black = imagecreatetruecolor(20, 20);
imagefilledrectangle($black, 0, 0, 19, 19, imagecolorallocate($black, 0, 0, 0));
imagefilledrectangle($black, 5, 5, 14, 14, $red);
$cropped2 = imagecropauto($black, IMG_CROP_BLACK);
var_dump($cropped2 instanceof GdImage);
if ($cropped2) {
    var_dump(imagesx($cropped2), imagesy($cropped2));
}
$cropped3 = imagecropauto($black, IMG_CROP_THRESHOLD, 0.5, imagecolorallocate($black, 0, 0, 0));
var_dump($cropped3 instanceof GdImage);

// Scale
$scaled = imagescale($src, 20);
var_dump($scaled instanceof GdImage);
var_dump(imagesx($scaled), imagesy($scaled));
$scaled2 = imagescale($src, 20, 10);
var_dump(imagesx($scaled2), imagesy($scaled2));
$scaled3 = imagescale($src, -1, 15);
var_dump(imagesx($scaled3), imagesy($scaled3));

// Flip
$flip = imagecreatetruecolor(4, 4);
$c1 = imagecolorallocate($flip, 1, 2, 3);
imagesetpixel($flip, 0, 0, $c1);
var_dump(imageflip($flip, IMG_FLIP_HORIZONTAL));
var_dump(imagecolorat($flip, 3, 0) === $c1);
var_dump(imageflip($flip, IMG_FLIP_VERTICAL));
var_dump(imagecolorat($flip, 3, 3) === $c1);
var_dump(imageflip($flip, IMG_FLIP_BOTH));

// Filters
var_dump(imagefilter($src, IMG_FILTER_NEGATE));
var_dump(imagefilter($src, IMG_FILTER_GRAYSCALE));
var_dump(imagefilter($src, IMG_FILTER_BRIGHTNESS, 20));
var_dump(imagefilter($src, IMG_FILTER_CONTRAST, 10));
var_dump(imagefilter($src, IMG_FILTER_COLORIZE, 10, 20, 30));
var_dump(imagefilter($src, IMG_FILTER_EDGEDETECT));
var_dump(imagefilter($src, IMG_FILTER_EMBOSS));
var_dump(imagefilter($src, IMG_FILTER_GAUSSIAN_BLUR));
var_dump(imagefilter($src, IMG_FILTER_SELECTIVE_BLUR));
var_dump(imagefilter($src, IMG_FILTER_MEAN_REMOVAL));
var_dump(imagefilter($src, IMG_FILTER_SMOOTH, 5.0));
var_dump(imagefilter($src, IMG_FILTER_PIXELATE, 2));
var_dump(imagefilter($src, IMG_FILTER_SCATTER, 1, 2));

// Convolution
$conv = imagecreatetruecolor(10, 10);
$g = imagecolorallocate($conv, 128, 128, 128);
imagefilledrectangle($conv, 0, 0, 9, 9, $g);
var_dump(imageconvolution($conv, [[1, 1, 1], [1, 1, 1], [1, 1, 1]], 9, 0));

// Affine
var_dump(imageaffinematrixget(IMG_AFFINE_TRANSLATE, ['x' => 10, 'y' => 20]));
var_dump(imageaffinematrixget(IMG_AFFINE_SCALE, ['x' => 2, 'y' => 3]));
$rotm = imageaffinematrixget(IMG_AFFINE_ROTATE, 45);
var_dump(count($rotm));
var_dump(imageaffinematrixget(IMG_AFFINE_SHEAR_HORIZONTAL, 10));
var_dump(imageaffinematrixget(IMG_AFFINE_SHEAR_VERTICAL, 10));

$cat = imageaffinematrixconcat(
    [1, 0, 0, 1, 10, 20],
    [2, 0, 0, 2, 0, 0]
);
var_dump(is_array($cat), count($cat));

$aff = imageaffine($src, [1, 0, 0, 1, 10, 20]);
var_dump($aff instanceof GdImage);
var_dump(imagesx($aff), imagesy($aff));
$aff2 = imageaffine($src, [1, 0, 0, 1, 0, 0], ['x' => 0, 'y' => 0, 'width' => 10, 'height' => 10]);
var_dump(imagesx($aff2), imagesy($aff2));

// Interpolation
var_dump(imagegetinterpolation($src));
var_dump(imagesetinterpolation($src, IMG_BICUBIC));
var_dump(imagegetinterpolation($src) === IMG_BICUBIC);
var_dump(imagesetinterpolation($src));

// Errors
try {
    imageflip($src, 99);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imagefilter($src, 99);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imageconvolution($conv, [[1, 1], [1, 1], [1, 1]], 1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imageconvolution($conv, [[1, 1, 1], [1, 1, 1], [1, 1, 1]], 0, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imagecrop($src, ['x' => 0, 'y' => 0, 'width' => 10]);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imagescale($src, -1, -1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imageaffine($src, [1, 2, 3]);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    imageaffinematrixget(99, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
