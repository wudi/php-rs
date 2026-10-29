<?php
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
