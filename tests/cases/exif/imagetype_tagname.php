<?php
// exif_imagetype / exif_tagname / argument handling
foreach (['image007.jpg', 'image018.tiff', 'nokia.jpg'] as $f) {
    var_dump(exif_imagetype(__DIR__ . "/$f"));
}

// a synthetic GIF/PNG/BMP header
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("GIF89a")));
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("\x89PNG\r\n\x1a\n")));
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("BM")));
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("II\x2A\x00")));
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("MM\x00\x2A")));
var_dump(exif_imagetype('data://text/plain;base64,' . base64_encode("nonsense")));

// the types past the 3-byte table: a short WBMP, an XBM text header, an
// AVIF ftyp box, a RIFF/WEBP, an IFF FORM, and a RIFF that is not WEBP
$mk = fn($s) => 'data://text/plain;base64,' . base64_encode($s);
var_dump(exif_imagetype($mk("\x00\x00\x03\x02")));
var_dump(exif_imagetype($mk("#define x_width 16\n#define x_height 16\nstatic char x_bits[] = {0};\n")));
var_dump(exif_imagetype($mk("\x00\x00\x00\x1cftypavif\x00\x00\x00\x00avifmif1miaf")));
var_dump(exif_imagetype($mk("RIFF\x00\x00\x00\x00WEBPVP8 ")));
var_dump(exif_imagetype($mk("RIFF\x00\x00\x00\x00WAVEfmt ")));
var_dump(exif_imagetype($mk("FORM\x00\x00\x00\x08ILBM")));

foreach ([0x0110, 0x010F, 0x0100, -1, 0xFFFF, 0x12345] as $t) {
    var_dump(exif_tagname($t));
}

function t($f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}
t(fn() => exif_read_data(''));
t(fn() => exif_read_data("a\0b"));
t(fn() => exif_thumbnail(''));
t(fn() => exif_imagetype(''));
t(fn() => exif_imagetype("a\0b"));
t(fn() => exif_read_data('/nonexistent/x.jpg'));
t(fn() => exif_read_data('nope://x'));
t(fn() => exif_imagetype('/nonexistent/x.jpg'));
t(fn() => exif_tagname('x'));
