//! Observations from PHP 8.5 with the imagick 3.8.1 extension under -n.

#[test]
fn basic_create_resize() {
    super::Case::new(
        "imagick/basic_create_resize.php",
        r#"<?php
$im = new Imagick();
var_dump($im->newImage(40, 20, 'red', 'png'));
var_dump($im->getImageWidth(), $im->getImageHeight());
var_dump($im->getImageFormat());
$im->setImageFormat('png');
var_dump($im->resizeImage(20, 10, Imagick::FILTER_LANCZOS, 1));
var_dump($im->getImageGeometry());
$blob = $im->getImageBlob();
var_dump(strlen($blob) > 0);
$im2 = new Imagick();
var_dump($im2->readImageBlob($blob));
var_dump($im2->getImageWidth(), $im2->getImageHeight());
echo "ok\n";
"#,
    )
    .check(
        r#"bool(true)
int(40)
int(20)
string(3) "PNG"
bool(true)
array(2) {
  ["width"]=>
  int(20)
  ["height"]=>
  int(10)
}
bool(true)
bool(true)
int(20)
int(10)
ok
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn common_ops() {
    super::Case::new(
        "imagick/common_ops.php",
        r#"<?php
$im = new Imagick();
$im->newImage(40, 20, 'red', 'png');
var_dump($im->getImageIndex(), $im->getIteratorIndex());
var_dump($im->getImagePage());
var_dump($im->normalizeImage());
var_dump($im->shearImage('white', 0, 0));
var_dump($im->getImageWidth(), $im->getImageHeight());
$bg = $im->getImageBackgroundColor();
var_dump($bg instanceof ImagickPixel);
$im->setImageIndex(0);
$clone = clone $im;
var_dump($clone->getImageWidth());
$over = new Imagick();
$over->newImage(4, 4, 'blue', 'png');
var_dump($im->compositeImageGravity($over, Imagick::COMPOSITE_OVER, Imagick::GRAVITY_CENTER));
$px = $im->getImagePixelColor(20, 10)->getColor();
var_dump($px['r'], $px['g'], $px['b'], $px['a']);
$id = $im->identifyImage();
var_dump($id['geometry']['width'], isset($id['format'], $id['mimetype'], $id['signature']));
echo "ok\n";
"#,
    )
    .check(
        r#"int(0)
int(0)
array(4) {
  ["width"]=>
  int(0)
  ["height"]=>
  int(0)
  ["x"]=>
  int(0)
  ["y"]=>
  int(0)
}
bool(true)
bool(true)
int(40)
int(20)
bool(true)
int(40)
bool(true)
int(0)
int(0)
int(255)
int(1)
int(40)
bool(true)
ok
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn draw_pixel_iterate() {
    super::Case::new(
        "imagick/draw_pixel_iterate.php",
        r#"<?php
$im = new Imagick();
$im->newImage(16, 16, 'white', 'png');
$draw = new ImagickDraw();
$draw->setFillColor('blue');
$draw->rectangle(2, 2, 10, 10);
var_dump($im->drawImage($draw));
$pixel = $im->getImagePixelColor(4, 4);
var_dump($pixel instanceof ImagickPixel);
$c = $pixel->getColor();
var_dump(isset($c['r'], $c['g'], $c['b']));
$im->setImageFormat('png');
foreach ($im as $frame) {
    var_dump($frame->getImageWidth());
}
$it = new ImagickPixelIterator($im);
$row = $it->getCurrentIteratorRow();
var_dump(is_array($row) && count($row) === 16);
$k = ImagickKernel::fromMatrix([[0,1,0],[1,-4,1],[0,1,0]]);
var_dump($k instanceof ImagickKernel);
var_dump(count($k->getMatrix()) === 3);
echo "ok\n";
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
int(16)
bool(true)
bool(true)
bool(true)
ok
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn exceptions_and_empty() {
    super::Case::new(
        "imagick/exceptions_and_empty.php",
        r#"<?php
$im = new Imagick();
try {
    $im->getImageWidth();
    echo "NOEX\n";
} catch (ImagickException $e) {
    echo get_class($e), ":", $e->getMessage(), ":", $e->getCode(), "\n";
}
try {
    $im->readImage('/no/such/imagick-file.png');
    echo "NOEX2\n";
} catch (ImagickException $e) {
    echo get_class($e), ":", $e->getCode() !== 0 ? "code-set" : "code-zero", "\n";
}
var_dump(class_exists('ImagickDrawException'));
var_dump(Imagick::IMAGICK_EXTVER);
var_dump(count(new Imagick()));
"#,
    )
    .check(
        r#"ImagickException:Can not process empty Imagick object:1
ImagickException:code-set
bool(true)
string(5) "3.8.1"
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn geometry_and_draw() {
    super::Case::new(
        "imagick/geometry_and_draw.php",
        r#"<?php
$im = new Imagick();
$im->newPseudoImage(200, 100, 'XC:white');
$im->setImageBackgroundColor('pink');
$im->thumbnailImage(80, 80, true, true);
echo $im->getImageWidth(), 'x', $im->getImageHeight(), "\n";

$im = new Imagick();
$im->newPseudoImage(1128, 1128, 'XC:white');
$im->cropThumbnailImage(250, 250);
echo $im->getImageWidth(), 'x', $im->getImageHeight(), "\n";

$draw = new ImagickDraw();
$draw->polygon([
    ['x' => 1, 'y' => 2],
    ['x' => 3, 'y' => 4],
]);
try {
    $draw->polygon([[]]);
    echo "polygon-missed\n";
} catch (ImagickDrawException $e) {
    echo "polygon-caught\n";
}

$im = new Imagick();
$im->newImage(20, 20, 'white', 'png');
$im->setImageVirtualPixelMethod(Imagick::VIRTUALPIXELMETHOD_TRANSPARENT);
echo $im->getImageVirtualPixelMethod(), "\n";
echo $im->getAntialias() ? "aa\n" : "noaa\n";
"#,
    )
    .check(
        r#"80x80
250x250
polygon-caught
7
aa
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn open_basedir() {
    super::Case::new(
        "imagick/open_basedir.php",
        r#"<?php
$tmp = sys_get_temp_dir() . '/phprs-imagick-basedir.png';
$im = new Imagick();
$im->newImage(4, 4, 'white', 'png');
$im->writeImage($tmp);
ini_set('open_basedir', '/no/such/php-rs-imagick-dir');
try {
    $deny = new Imagick();
    $deny->readImage($tmp);
    echo "allowed\n";
} catch (ImagickException $e) {
    echo get_class($e), "\n";
    echo (str_contains($e->getMessage(), 'open_basedir') ? "basedir" : "other"), "\n";
}
ini_set('open_basedir', '');
@unlink($tmp);
"#,
    )
    .check(
        r#"ImagickException
basedir
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pixels_and_iterator() {
    super::Case::new(
        "imagick/pixels_and_iterator.php",
        r#"<?php
$im = new Imagick();
$im->newPseudoImage(8, 4, 'XC:red');
$it = $im->getPixelIterator();
$rows = 0;
$pixels = 0;
foreach ($it as $row) {
    $rows++;
    foreach ($row as $pixel) {
        $pixels++;
        $pixel->setColor('blue');
    }
    $it->syncIterator();
}
echo "$rows $pixels\n";
$c = $im->getImagePixelColor(0, 0)->getColor();
echo $c['b'] > 200 ? "painted\n" : "unpainted\n";

$im->setImageFormat('png');
$exported = $im->exportImagePixels(0, 0, 1, 1, 'RGB', Imagick::PIXEL_CHAR);
echo implode(',', $exported), "\n";
$exported = $im->exportImagePixels(0, 0, 1, 1, 'RGB', Imagick::PIXEL_SHORT);
echo ($exported[2] > 60000) ? "short-blue\n" : "short-bad\n";
"#,
    )
    .check(
        r#"4 32
painted
0,0,255
short-blue
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn properties_and_color() {
    super::Case::new(
        "imagick/properties_and_color.php",
        r#"<?php
$im = new Imagick();
$im->newPseudoImage(100, 80, 'XC:red');
$im->setImageFormat('png');
echo $im->width, 'x', $im->height, "\n";
echo $im->format, "\n";
echo isset($im->width) ? "isset\n" : "missing\n";
echo $im->foobar, "silent\n";

$pixel = new ImagickPixel('red');
$q = $pixel->getColorQuantum();
echo Imagick::getQuantum(), "\n";
echo ($q['r'] > 0 && $q['a'] > 0) ? "quantum\n" : "bad\n";
$c = $pixel->getColor();
echo $c['r'], ',', $c['a'], "\n";
"#,
    )
    .check(
        r#"100x80
png
missing
silent
65535
quantum
255,1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn properties_subclass() {
    super::Case::new(
        "imagick/properties_subclass.php",
        r#"<?php
$im = new Imagick();
$im->newPseudoImage(100, 80, 'XC:red');
$im->setImageFormat('png');
echo $im->width, 'x', $im->height, ' ', $im->format, "\n";
var_dump(isset($im->width), empty($im->width), $im->width ?? 'nil');
var_dump(isset($im->foobar), empty($im->foobar), $im->foobar ?? 'nil');

class ImagickDeclared extends Imagick {
    public $width = 112233;
    public $mine = 7;
}
$d = new ImagickDeclared('magick:logo');
var_dump($d->width, $d->height, $d->mine);
var_dump(isset($d->width), isset($d->height), $d->height ?? 'nil', empty($d->height));

class ImagickMagic extends Imagick {
    public function __get($n) { echo "__get $n\n"; return 'g'; }
    public function __isset($n) { echo "__isset $n\n"; return false; }
}
$m = new ImagickMagic('magick:logo');
var_dump($m->height);
var_dump(isset($m->height));
var_dump($m->height ?? 'nil');
"#,
    )
    .check(
        r#"100x80 png
bool(false)
bool(true)
int(100)
bool(false)
bool(true)
string(3) "nil"
int(112233)
int(480)
int(7)
bool(true)
bool(false)
int(480)
bool(true)
__isset height
int(480)
__isset height
bool(false)
__isset height
int(480)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn properties_write() {
    super::Case::new(
        "imagick/properties_write.php",
        r#"<?php
class A extends Imagick { public $x = 1; }
$i = new A; $i->newImage(4,4,'red');
$i->foo = 3; var_dump($i->foo);
$i->bar[] = 1; var_dump($i->bar);
$i->n += 2; var_dump($i->n);
$r = &$i->ref; $r = 5; var_dump($i->ref);
unset($i->width);
$i->width[] = 1; var_dump($i->width);
"#,
    )
    .check(
        r#"
Deprecated: Creation of dynamic property A::$foo is deprecated in Standard input code on line 4
int(3)

Deprecated: Creation of dynamic property A::$bar is deprecated in Standard input code on line 5
array(1) {
  [0]=>
  int(1)
}

Deprecated: Creation of dynamic property A::$n is deprecated in Standard input code on line 6

Warning: Undefined property: A::$n in Standard input code on line 6
int(2)

Deprecated: Creation of dynamic property A::$ref is deprecated in Standard input code on line 7
int(5)

Deprecated: Creation of dynamic property A::$width is deprecated in Standard input code on line 9
array(1) {
  [0]=>
  int(1)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn quantum_scale() {
    super::Case::new(
        "imagick/quantum_scale.php",
        r#"<?php
$a = new ImagickPixel('rgb(245, 0, 0)');
$b = new ImagickPixel('rgb(255, 0, 0)');
$root3 = 1.732050807568877;
$q = Imagick::getQuantum();
var_dump($a->isPixelSimilar($b, (9 / $root3) / 255.0));
var_dump($a->isPixelSimilar($b, (10 / $root3) / 255.0));
var_dump($a->isPixelSimilarQuantum($b, ((10 / $root3) / 255.0) * $q));
var_dump($a->isSimilar($b, ((10 / $root3) / 255.0) * $q));
var_dump($a->isSimilar($b, (10 / $root3) / 255.0));

$im = new Imagick();
$im->newPseudoImage(8, 8, 'XC:gray');
$im->sepiaToneImage(80);
echo $im->getImageWidth(), "\n";

$k = ImagickKernel::fromBuiltin(Imagick::KERNEL_EUCLIDEAN, '3!');
$m = $k->getMatrix();
echo count($m), 'x', count($m[0]), "\n";
$k2 = ImagickKernel::fromBuiltin(Imagick::KERNEL_EUCLIDEAN, '50%');
$m2 = $k2->getMatrix();
echo count($m2), 'x', count($m2[0]), "\n";
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
8
7x7
101x101
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn query_and_errors() {
    super::Case::new(
        "imagick/query_and_errors.php",
        r#"<?php
try {
    new Imagick(false);
} catch (ImagickException $e) {
    echo $e->getMessage(), "\n";
}

$opts = Imagick::getConfigureOptions('Q*');
$ok = true;
foreach ($opts as $key => $value) {
    if (stripos($key, 'q') !== 0) {
        $ok = false;
    }
}
echo $ok && count($opts) > 0 ? "configure\n" : "configure-bad\n";

$im = new Imagick();
$im->setExtract('10x10+0+0');
echo "extract\n";
$bg = $im->getBackgroundColor();
echo $bg->getColorAsString() !== '' ? "background\n" : "background-bad\n";

try {
    $empty = new Imagick();
    $empty->getImagesBlob();
} catch (ImagickException $e) {
    echo $e->getMessage(), "\n";
}

$im = new Imagick();
$im->newImage(10, 10, 'red', 'png');
try {
    $im->setImageIndex(3);
} catch (ImagickException $e) {
    echo $e->getMessage(), "\n";
}

$kernel = ImagickKernel::fromMatrix([
    [1, 0, -1],
    [1, 0, -1],
    [1, 0, -1],
]);
try {
    ImagickKernel::fromMatrix([
        [1, 0, -1],
        [1, 0, -1],
        [1, 0, -1],
    ], [-1, 0]);
    echo "origin-missed\n";
} catch (ImagickKernelException $e) {
    echo (str_starts_with($e->getMessage(), 'origin_x') ? "origin\n" : $e->getMessage() . "\n");
}
"#,
    )
    .check(
        r#"Constructor shouldn't be called with a boolean as the filename
configure
extract
background
Can not process empty Imagick object
Unable to set image index
origin
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn write_file_format() {
    super::Case::new(
        "imagick/write_file_format.php",
        r#"<?php
$jpeg = sys_get_temp_dir() . '/phprs-imagick-format.jpg';
$png = sys_get_temp_dir() . '/phprs-imagick-format.png';
$im = new Imagick();
$im->newPseudoImage(12, 12, 'XC:red');
$im->setImageFormat('jpeg');
$im->writeImage($jpeg);
$im->clear();

$fp = fopen($png, 'w+');
$im->readImage($jpeg);
$im->setImageFormat('png');
$im->writeImageFile($fp);
fclose($fp);
$identify = new Imagick($png);
echo $identify->getImageFormat(), "\n";

$fp = fopen($png, 'w+');
$im->readImage($jpeg);
$im->writeImageFile($fp, 'png');
fclose($fp);
$identify = new Imagick($png);
echo $identify->getImageFormat(), "\n";
@unlink($jpeg);
@unlink($png);
"#,
    )
    .check(
        r#"JPEG
PNG
"#
        .as_bytes(),
        0,
    );
}
