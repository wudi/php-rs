<?php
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
