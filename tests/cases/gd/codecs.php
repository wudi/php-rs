<?php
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
