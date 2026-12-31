# Use Imagick with php-rs

The built-in Imagick extension targets PECL Imagick 3.8.1. It binds the
system ImageMagick 7 MagickWand library. The module registers `Imagick`,
`ImagickDraw`, `ImagickPixel`, `ImagickPixelIterator`, `ImagickKernel`,
and the matching exception classes.

## Enable the extension

Install ImageMagick 7 development files so `pkg-config MagickWand`
succeeds and reports a 7.x version, then build `php-cli` with the
`ext-imagick` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-imagick
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri imagick
```

The build fails with a clear error when MagickWand is missing or older
than ImageMagick 7.
`scripts/gen_imagick.py <imagick-source> <php-with-imagick>` regenerates the
class declarations, the MagickWand FFI table and the auto-bound methods from
the PECL sources, a reference CLI and the installed MagickWand headers.
`scripts/check_imagick_ffi.py` compares the arity and ABI types of every FFI
declaration with the C prototypes reported by clang.

## Create, resize, and encode an image

```php
<?php
$im = new Imagick();
$im->newImage(320, 240, 'steelblue', 'png');
$im->setImageCompressionQuality(85);
$im->resizeImage(160, 120, Imagick::FILTER_LANCZOS, 1);
$im->setImageFormat('jpeg');
file_put_contents('out.jpg', $im->getImageBlob());
```

Common operations used by Intervention Image, WordPress, and Spatie —
`readImage`, `readImageBlob`, `writeImage`, `thumbnailImage`,
`cropImage`, `compositeImage`, `compositeImageGravity`, `blurImage`,
`setImageFormat`, `getImageGeometry`, `getImagePage`, `identifyImage`,
cloning, and iteration — are implemented against MagickWand and checked
against the reference extension.

`$image->width`, `$image->height`, and `$image->format` are virtual
properties. Reading any other undefined property on an Imagick object
returns `null` without a warning, matching PECL Imagick. PECL overrides
`read_property` only, so `isset($image->width)` is false and
`empty($image->width)` is true even when the image has a size. Declared
subclass properties win over the virtual names. Subclass `__isset` and
`__get` still run for `isset` / `empty`, while a successful virtual read
returns the image dimension.

`ImagickPixel::isPixelSimilar` treats fuzz as a 0–1 ratio and scales it
by `QuantumRange`. `isPixelSimilarQuantum` and the `isSimilar` alias
take a quantum distance. `sepiaToneImage` scales its threshold by
`QuantumRange / 100`. Distance kernels from `ImagickKernel::fromBuiltin`
apply the PECL `%` and `!` geometry flags against `QuantumRange`.

File reads and writes honor `open_basedir` and the php-rs sandbox
(`fs_read` / `fs_write`, and `net` for URL-like paths). Virtual formats
such as `xc:white` skip the filesystem existence check, matching
upstream. Paths that use `@file`, `format:path`, fonts, profiles, and
`readImages` / `writeImages` go through the same checks. Coders such as
`msl:`, `url:`, `http:`, and `ephemeral:` are rejected.

Quantum values cross the MagickWand boundary through C wrappers that
always use `double`, so HDRI builds where `Quantum` is `float` and
non-HDRI builds where it is an integer stay ABI-safe. `ChannelType` is
checked to be int-sized at shim compile time.

## Coverage

The runtime class surface matches PECL Imagick 3.8.1: 398 `Imagick`
methods, 134 `ImagickDraw` methods, 21 `ImagickPixel` methods, 21
`ImagickPixelIterator` methods, 7 `ImagickKernel` methods, and 628
`Imagick` constants.

Most methods are either auto-bound from a single MagickWand call or
hand-written. `animateImages` depends on an X11-capable ImageMagick
build. `setImageProgressMonitor` writes progress lines when
`imagick.progress_monitor` is enabled. `setProgressMonitor` invokes a
PHP callback and cancels the operation when the callback returns
`false`.

`exportImagePixels` returns integers for `PIXEL_CHAR`, `PIXEL_SHORT`,
`PIXEL_LONG`, and non-HDRI `PIXEL_QUANTUM`, and floats for
`PIXEL_FLOAT`, `PIXEL_DOUBLE`, and HDRI `PIXEL_QUANTUM`.

## Known differences

- ImageMagick 7 removed several `*Channel` entry points. php-rs vendors
  the PECL IM6-to-IM7 compatibility shims so channel arguments still
  work on ImageMagick 7.
- Exact MagickWand warning text can differ when ImageMagick itself
  reports a different library build, but exception classes and empty
  wand checks follow PECL Imagick.
- `phpinfo()` / `--ri imagick` report the system ImageMagick version
  rather than a compiled-in PECL banner string when those strings differ.
- Display and animate helpers need a working X11 delegate. Headless
  builds throw or return `false` when ImageMagick cannot open a display.
- The Debian linux-test image ships ImageMagick 6. Clippy there compiles
  against a MagickWand 7 stand-in; runtime Imagick checks use a host or
  release image with ImageMagick 7.
