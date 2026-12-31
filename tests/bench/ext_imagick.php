<?php
// Hot-path timings for Imagick create, resize, blur, and blob encode.

function bench(string $label, callable $fn, int $n): void {
    $t0 = hrtime(true);
    for ($i = 0; $i < $n; $i++) {
        $fn();
    }
    $ms = (hrtime(true) - $t0) / 1e6;
    printf("%s: %.2f ms (%d iterations)\n", $label, $ms, $n);
}

$make = static function (): Imagick {
    $im = new Imagick();
    $im->newImage(320, 240, 'steelblue', 'png');
    $im->setImageFormat('png');
    return $im;
};

bench('newImage 320x240', static function () {
    $im = new Imagick();
    $im->newImage(320, 240, 'steelblue', 'png');
}, 50);

bench('resizeImage 160x120', static function () use ($make) {
    $im = $make();
    $im->resizeImage(160, 120, Imagick::FILTER_LANCZOS, 1);
}, 40);

bench('blurImage', static function () use ($make) {
    $im = $make();
    $im->blurImage(1.0, 0.5);
}, 30);

bench('getImageBlob png', static function () use ($make) {
    $im = $make();
    $im->getImageBlob();
}, 40);
