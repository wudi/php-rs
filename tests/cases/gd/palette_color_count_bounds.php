<?php
// requires: gd

$image = imagecreatetruecolor(2, 2);
$red = imagecolorallocate($image, 255, 0, 0);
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
