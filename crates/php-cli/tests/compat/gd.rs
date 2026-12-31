#[cfg(feature = "ext-gd")]
#[test]
fn codecs() {
    super::Case::new("gd/codecs.php", r##"<?php
// requires: gd

$tmp_dir = sys_get_temp_dir() . '/gd_test_' . getmypid();
mkdir($tmp_dir);
// warnings embed the file name, so work from inside the directory and use
// bare names: both binaries then print identical text
$cwd = getcwd();
chdir($tmp_dir);

$im = imagecreatetruecolor(20, 20);
$red = imagecolorallocate($im, 255, 0, 0);
$green = imagecolorallocate($im, 0, 255, 0);
$blue = imagecolorallocate($im, 0, 0, 255);
imagefilledrectangle($im, 0, 0, 9, 19, $red);
imagefilledrectangle($im, 10, 0, 19, 19, $blue);

// PNG
$png_file = "test.png";
var_dump(imagepng($im, $png_file));
$im_png = imagecreatefrompng($png_file);
var_dump($im_png instanceof GdImage);
var_dump(imagesx($im_png), imagesy($im_png));

// PNG via stream resource
$png_stream_file = "test_stream.png";
$fp = fopen($png_stream_file, 'wb');
var_dump(imagepng($im, $fp));
fclose($fp);
var_dump(filesize($png_stream_file) > 0);

// JPEG
$jpg_file = "test.jpg";
var_dump(imagejpeg($im, $jpg_file, 80));
$im_jpg = imagecreatefromjpeg($jpg_file);
var_dump($im_jpg instanceof GdImage);
var_dump(imagesx($im_jpg), imagesy($im_jpg));

// GIF (needs palette or auto-converts)
$gif_file = "test.gif";
var_dump(imagegif($im, $gif_file));
$im_gif = imagecreatefromgif($gif_file);
var_dump($im_gif instanceof GdImage);
var_dump(imagesx($im_gif), imagesy($im_gif));

// WebP
$webp_file = "test.webp";
var_dump(imagewebp($im, $webp_file));
$im_webp = imagecreatefromwebp($webp_file);
var_dump($im_webp instanceof GdImage);
var_dump(imagesx($im_webp), imagesy($im_webp));

// AVIF
$avif_file = "test.avif";
var_dump(imageavif($im, $avif_file));
$im_avif = imagecreatefromavif($avif_file);
var_dump($im_avif instanceof GdImage);
var_dump(imagesx($im_avif), imagesy($im_avif));

// BMP
$bmp_file = "test.bmp";
var_dump(imagebmp($im, $bmp_file));
$im_bmp = imagecreatefrombmp($bmp_file);
var_dump($im_bmp instanceof GdImage);
var_dump(imagesx($im_bmp), imagesy($im_bmp));

// WBMP
$wbmp_file = "test.wbmp";
var_dump(imagewbmp($im, $wbmp_file));
$im_wbmp = imagecreatefromwbmp($wbmp_file);
var_dump($im_wbmp instanceof GdImage);
var_dump(imagesx($im_wbmp), imagesy($im_wbmp));

// XBM
$xbm_file = "test.xbm";
var_dump(imagexbm($im, $xbm_file));
$im_xbm = imagecreatefromxbm($xbm_file);
var_dump($im_xbm instanceof GdImage);
var_dump(imagesx($im_xbm), imagesy($im_xbm));

// GD and GD2
$gd_file = "test.gd";
var_dump(imagegd($im, $gd_file));
$im_gd = imagecreatefromgd($gd_file);
var_dump($im_gd);

$gd2_file = "test.gd2";
var_dump(imagegd2($im, $gd2_file));
$im_gd2 = imagecreatefromgd2($gd2_file);
var_dump($im_gd2);

// GD2 part
$im_gd2part = imagecreatefromgd2part($gd2_file, 5, 5, 10, 10);
var_dump($im_gd2part);

// imagecreatefromstring
ob_start();
imagepng($im);
$png_data = ob_get_clean();
$from_str = imagecreatefromstring($png_data);
var_dump($from_str instanceof GdImage);
var_dump(imagesx($from_str), imagesy($from_str));

// Buffer output for XBM
ob_start();
imagexbm($im, null);
$xbm_data = ob_get_clean();
var_dump(str_contains($xbm_data, "#define image_width 20"));

// Errors and validations
try {
    imagepng($im, null, 15);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagejpeg($im, null, 150);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagepng($im, 42);
} catch (TypeError $e) {
    echo $e->getMessage() . "\n";
}

try {
    imagecreatefromgd2part($gd2_file, 0, 0, 0, 10);
} catch (ValueError $e) {
    echo $e->getMessage() . "\n";
}

imagecreatefromstring("short");
imagecreatefromstring("unrecognized format data 12345");
imagecreatefrompng("nonexistent.png");

// Cleanup
@unlink($png_file);
@unlink($png_stream_file);
@unlink($jpg_file);
@unlink($gif_file);
@unlink($webp_file);
@unlink($avif_file);
@unlink($bmp_file);
@unlink($wbmp_file);
@unlink($xbm_file);
@unlink($gd_file);
@unlink($gd2_file);
chdir($cwd);
@rmdir($tmp_dir);
"##)
        .check(r#"bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)
bool(true)
bool(true)
int(20)
int(20)

Warning: imagegd(): GD image support has been disabled
 in Standard input code on line 83
bool(true)

Warning: imagecreatefromgd(): GD image support has been disabled
 in Standard input code on line 84

Warning: imagecreatefromgd(): "test.gd" is not a valid GD file in Standard input code on line 84
bool(false)

Warning: imagegd2(): GD2 image support has been disabled
 in Standard input code on line 88
bool(true)

Warning: imagecreatefromgd2(): GD2 image support has been disabled
 in Standard input code on line 89

Warning: imagecreatefromgd2(): "test.gd2" is not a valid GD2 file in Standard input code on line 89
bool(false)

Warning: imagecreatefromgd2part(): GD2 image support has been disabled
 in Standard input code on line 93

Warning: imagecreatefromgd2part(): "test.gd2" is not a valid GD2 file in Standard input code on line 93
bool(false)
bool(true)
int(20)
int(20)
bool(true)
imagepng(): Argument #3 ($quality) must be between -1 and 9
imagejpeg(): Argument #3 ($quality) must be at between -1 and 100
imagepng(): Argument #2 ($file) must be a file name or a stream resource, int given
imagecreatefromgd2part(): Argument #4 ($width) must be greater than or equal to 1

Warning: imagecreatefromstring(): Data is not in a recognized format in Standard input code on line 135

Warning: imagecreatefromstring(): Data is not in a recognized format in Standard input code on line 136

Warning: imagecreatefrompng(nonexistent.png): Failed to open stream: No such file or directory in Standard input code on line 137
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-gd")]
#[test]
fn getimagesize() {
    super::Case::new("gd/getimagesize.php", r#"<?php
// requires: gd

// image_type_to_mime_type / image_type_to_extension
foreach ([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 99] as $t) {
    echo $t, " => ", image_type_to_mime_type($t), " / ";
    var_dump(image_type_to_extension($t), image_type_to_extension($t, false));
}

$tmp_dir = sys_get_temp_dir() . '/gd_size_' . getmypid();
mkdir($tmp_dir);

$mk = function (int $w, int $h): GdImage {
    $im = imagecreatetruecolor($w, $h);
    imagecolorallocate($im, 10, 20, 30);
    return $im;
};

foreach ([['png', 'imagepng'], ['jpeg', 'imagejpeg'], ['gif', 'imagegif'], ['webp', 'imagewebp'],
          ['bmp', 'imagebmp'], ['wbmp', 'imagewbmp'], ['xbm', 'imagexbm'], ['avif', 'imageavif']] as [$ext, $fn]) {
    $file = "$tmp_dir/$ext.$ext";
    $im = $mk($ext === 'xbm' ? 13 : 31, 17);
    $fn($im, $file);
    $size = getimagesize($file);
    echo $ext, ": ";
    var_dump(is_array($size), $size[0] ?? null, $size[1] ?? null, $size[2] ?? null, $size['mime'] ?? null);
}

// fromstring parity with the file variant
$im = $mk(24, 12);
ob_start();
imagepng($im);
$png = ob_get_clean();
$a = getimagesize("$tmp_dir/png.png");
$b = getimagesizefromstring($png);
var_dump($a[0] === $b[0], $a[1] === $b[1], $a[2] === $b[2], $a['mime'] === $b['mime']);

// the by-ref info array receives the JPEG APP0 payload
$im = $mk(8, 8);
imagejpeg($im, "$tmp_dir/app0.jpg");
$info = null;
$size = getimagesize("$tmp_dir/app0.jpg", $info);
var_dump(is_array($info), array_keys($info));
var_dump(str_starts_with($info['APP0'], 'JFIF'));

// Failure cases
var_dump(getimagesizefromstring("not an image at all"));
// a fixed name, so the warning text matches the reference byte for byte
var_dump(getimagesize("gd-no-such-image.png"));
try {
    getimagesize("bad\0path");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

foreach (glob("$tmp_dir/*") as $f) {
    @unlink($f);
}
@rmdir($tmp_dir);
"#)
        .check(r#"0 => application/octet-stream / bool(false)
bool(false)
1 => image/gif / string(4) ".gif"
string(3) "gif"
2 => image/jpeg / string(5) ".jpeg"
string(4) "jpeg"
3 => image/png / string(4) ".png"
string(3) "png"
4 => application/x-shockwave-flash / string(4) ".swf"
string(3) "swf"
5 => image/psd / string(4) ".psd"
string(3) "psd"
6 => image/bmp / string(4) ".bmp"
string(3) "bmp"
7 => image/tiff / string(5) ".tiff"
string(4) "tiff"
8 => image/tiff / string(5) ".tiff"
string(4) "tiff"
9 => application/octet-stream / string(4) ".jpc"
string(3) "jpc"
10 => image/jp2 / string(4) ".jp2"
string(3) "jp2"
11 => application/octet-stream / string(4) ".jpx"
string(3) "jpx"
12 => application/octet-stream / string(4) ".jb2"
string(3) "jb2"
13 => application/x-shockwave-flash / string(4) ".swf"
string(3) "swf"
14 => image/iff / string(4) ".iff"
string(3) "iff"
15 => image/vnd.wap.wbmp / string(4) ".bmp"
string(3) "bmp"
16 => image/xbm / string(4) ".xbm"
string(3) "xbm"
17 => image/vnd.microsoft.icon / string(4) ".ico"
string(3) "ico"
18 => image/webp / string(5) ".webp"
string(4) "webp"
19 => image/avif / string(5) ".avif"
string(4) "avif"
20 => image/heif / string(5) ".heif"
string(4) "heif"
99 => application/octet-stream / bool(false)
bool(false)
png: bool(true)
int(31)
int(17)
int(3)
string(9) "image/png"
jpeg: bool(true)
int(31)
int(17)
int(2)
string(10) "image/jpeg"
gif: bool(true)
int(31)
int(17)
int(1)
string(9) "image/gif"
webp: bool(true)
int(31)
int(17)
int(18)
string(10) "image/webp"
bmp: bool(true)
int(31)
int(17)
int(6)
string(9) "image/bmp"
wbmp: bool(true)
int(31)
int(17)
int(15)
string(18) "image/vnd.wap.wbmp"
xbm: bool(true)
int(13)
int(17)
int(16)
string(9) "image/xbm"
avif: bool(true)
int(31)
int(17)
int(19)
string(10) "image/avif"
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
array(1) {
  [0]=>
  string(4) "APP0"
}
bool(true)
bool(false)

Warning: getimagesize(gd-no-such-image.png): Failed to open stream: No such file or directory in Standard input code on line 49
bool(false)
getimagesize(): Argument #1 ($filename) must not contain any null bytes
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-gd")]
#[test]
fn text_and_font() {
    super::Case::new(
        "gd/text_and_font.php",
        r#"<?php
// requires: gd

// Builtin fonts
var_dump(imagefontwidth(1), imagefontheight(1));
var_dump(imagefontwidth(2), imagefontheight(2));
var_dump(imagefontwidth(3), imagefontheight(3));
var_dump(imagefontwidth(4), imagefontheight(4));
var_dump(imagefontwidth(5), imagefontheight(5));
var_dump(imagefontwidth(0), imagefontheight(0));
var_dump(imagefontwidth(99), imagefontheight(99));

// Drawing with builtin fonts
$im = imagecreatetruecolor(60, 40);
$white = imagecolorallocate($im, 255, 255, 255);
$red = imagecolorallocate($im, 255, 0, 0);

var_dump(imagechar($im, 1, 2, 2, 'A', $red));
var_dump(imagecharup($im, 2, 10, 10, 'B', $white));
var_dump(imagestring($im, 3, 2, 20, 'Hello', $red));
var_dump(imagestringup($im, 4, 20, 38, 'Up', $white));

// The pixels actually painted must match gd
$painted = 0;
for ($y = 0; $y < 40; $y++) {
    for ($x = 0; $x < 60; $x++) {
        if (imagecolorat($im, $x, $y) != 0) {
            $painted++;
        }
    }
}
var_dump($painted > 0);

// imageloadfont round trip via a generated .gd font
$font_file = tempnam(sys_get_temp_dir(), 'gd_font_');
$nchars = 3;
$w = 4;
$h = 5;
$hdr = pack('l4', $nchars, 32, $w, $h);
$body = str_repeat("\x01", $nchars * $w * $h);
file_put_contents($font_file, $hdr . $body);
$font = imageloadfont($font_file);
var_dump($font instanceof GdFont);
if ($font instanceof GdFont) {
    var_dump(imagefontwidth($font), imagefontheight($font));
    var_dump(imagechar($im, $font, 0, 0, ' ', $white));
}
@unlink($font_file);

// Truncated font header
$bad_font = tempnam(sys_get_temp_dir(), 'gd_badfont_');
file_put_contents($bad_font, "abc");
var_dump(imageloadfont($bad_font));
@unlink($bad_font);

// FreeType
$font_path = null;
foreach ([
    '/System/Library/Fonts/Supplemental/Arial.ttf',
    '/System/Library/Fonts/Helvetica.ttc',
    '/opt/homebrew/share/fonts/dejavu/DejaVuSans.ttf',
    '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf',
] as $candidate) {
    if (file_exists($candidate)) {
        $font_path = $candidate;
        break;
    }
}
if ($font_path !== null) {
    $bbox = imagettfbbox(12, 0, $font_path, 'Hi');
    var_dump(is_array($bbox), count($bbox));
    $bbox2 = imageftbbox(12, 0, $font_path, 'Hi');
    var_dump($bbox2 === $bbox);
    $r = imagettftext($im, 12, 0, 5, 25, $red, $font_path, 'Hi');
    var_dump(is_array($r), count($r));
    $r2 = imagefttext($im, 12, 0, 5, 35, $red, $font_path, 'Hi');
    var_dump(is_array($r2));
    // extended options: linespacing must be accepted
    $r3 = imagettftext($im, 12, 0, 5, 35, $red, $font_path, "A\nB", ['linespacing' => 1.5]);
    var_dump(is_array($r3));
    // missing font file yields a warning and false
    var_dump(@imagettfbbox(12, 0, '/nonexistent/font.ttf', 'Hi'));
}
"#,
    )
    .check(
        r#"int(5)
int(8)
int(6)
int(13)
int(7)
int(13)
int(8)
int(16)
int(9)
int(15)
int(5)
int(8)
int(9)
int(15)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(4)
int(5)
bool(true)

Warning: imageloadfont(): End of file while reading header in Standard input code on line 53
bool(false)
bool(true)
int(8)
bool(true)
bool(true)
int(8)
bool(true)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}
