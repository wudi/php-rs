#[cfg(feature = "ext-gd")]
#[test]
fn creation_and_info() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(5) "2.3.3"
bool(true)
bool(true)
bool(true)
int(495)
int(100)
int(50)
bool(false)
int(0)
int(1)
int(2)
int(3)
int(0)
array(4) {
  ["red"]=>
  int(255)
  ["green"]=>
  int(0)
  ["blue"]=>
  int(0)
  ["alpha"]=>
  int(0)
}
array(4) {
  ["red"]=>
  int(0)
  ["green"]=>
  int(0)
  ["blue"]=>
  int(255)
  ["alpha"]=>
  int(64)
}
int(1)
int(2)
int(1)
int(2)
int(3)
int(4)
array(4) {
  ["red"]=>
  int(200)
  ["green"]=>
  int(10)
  ["blue"]=>
  int(10)
  ["alpha"]=>
  int(0)
}
int(-1)
int(0)
bool(false)
bool(true)
bool(true)
array(2) {
  [0]=>
  int(96)
  [1]=>
  int(96)
}
bool(true)
array(2) {
  [0]=>
  int(300)
  [1]=>
  int(300)
}
int(4)
int(80)
int(40)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)

Deprecated: Function imagedestroy() is deprecated since 8.5, as it has no effect since PHP 8.0 in /case.php on line 70
bool(true)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-gd")]
#[test]
fn drawing() {
    super::assert_php(
        r#"<?php
// requires: gd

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
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(0)
  [2]=>
  int(49)
  [3]=>
  int(49)
}
bool(true)
array(4) {
  [0]=>
  int(5)
  [1]=>
  int(5)
  [2]=>
  int(40)
  [3]=>
  int(40)
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
imagesetstyle(): Argument #2 ($style) must not be empty
imagepolygon(): Argument #2 ($points) must have an even number of elements
imagefilledellipse(): Argument #4 ($width) must be between 0 and 2147483647
imagecolormatch(): Argument #2 ($image2) must be Palette
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-gd")]
#[test]
fn palette_color_count_bounds() {
    super::assert_php(
        r#"<?php
// requires: gd

$image = imagecreatetruecolor(2, 2);
// Use the center of a palette bin so both GD quantizers return the same RGB.
$red = imagecolorallocate($image, 252, 2, 4);
imagefill($image, 0, 0, $red);

foreach ([0, -1, 2147483648] as $colors) {
    try {
        imagetruecolortopalette($image, false, $colors);
    } catch (ValueError $error) {
        echo $error->getMessage(), "\n";
    }
}
var_dump(imagetruecolortopalette($image, false, 2147483647));
var_dump(imageistruecolor($image));
var_dump(imagecolorsforindex($image, imagecolorat($image, 0, 0)));
"#,
        r#"imagetruecolortopalette(): Argument #3 ($num_colors) must be between 1 and 2147483647
imagetruecolortopalette(): Argument #3 ($num_colors) must be between 1 and 2147483647
imagetruecolortopalette(): Argument #3 ($num_colors) must be between 1 and 2147483647
bool(true)
bool(false)
array(4) {
  ["red"]=>
  int(252)
  ["green"]=>
  int(2)
  ["blue"]=>
  int(4)
  ["alpha"]=>
  int(0)
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-gd")]
#[test]
fn transforms_and_filters() {
    // GD's bicubic interpolation support differs between the two builds.
    let bicubic = cfg!(target_os = "linux");
    super::assert_php(
        r#"<?php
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
"#,
        format!(r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(30)
int(40)
int(40)
int(30)
bool(true)
int(10)
int(10)
object(GdImage)#6 (0) {{
}}
bool(true)
int(20)
int(20)
bool(true)
int(10)
int(10)
bool(true)
bool(true)
int(20)
int(15)
int(20)
int(10)
int(20)
int(15)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(6) {{
  [0]=>
  float(1)
  [1]=>
  float(0)
  [2]=>
  float(0)
  [3]=>
  float(1)
  [4]=>
  float(10)
  [5]=>
  float(20)
}}
array(6) {{
  [0]=>
  float(2)
  [1]=>
  float(0)
  [2]=>
  float(0)
  [3]=>
  float(3)
  [4]=>
  float(0)
  [5]=>
  float(0)
}}
int(6)
array(6) {{
  [0]=>
  float(1)
  [1]=>
  float(0)
  [2]=>
  float(0.17632698070846498)
  [3]=>
  float(1)
  [4]=>
  float(0)
  [5]=>
  float(0)
}}
array(6) {{
  [0]=>
  float(1)
  [1]=>
  float(0.17632698070846498)
  [2]=>
  float(0)
  [3]=>
  float(1)
  [4]=>
  float(0)
  [5]=>
  float(0)
}}
bool(true)
int(6)
bool(true)
int(40)
int(30)
int(10)
int(10)
int(3)
bool({bicubic})
bool({bicubic})
bool(true)
imageflip(): Argument #2 ($mode) must be one of IMG_FLIP_VERTICAL, IMG_FLIP_HORIZONTAL, or IMG_FLIP_BOTH
imagefilter(): Argument #2 ($filter) must be one of the IMG_FILTER_* filter constants
imageconvolution(): Argument #2 ($matrix) must be a 3x3 array, matrix[0] only has 2 elements
imageconvolution(): Argument #3 ($divisor) must not be 0
imagecrop(): Argument #2 ($rectangle) must have a "height" key
Argument #2 ($width) and argument #3 ($height) cannot be both negative
imageaffine(): Argument #2 ($affine) must have 6 elements
imageaffinematrixget(): Argument #1 ($type) must be a valid element type
"#).as_bytes(),
        0,
    );
}
