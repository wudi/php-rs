<?php
$path = tempnam(sys_get_temp_dir(), 'fileinfo-empty');
try {
    foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_TYPE, FILEINFO_MIME_ENCODING] as $flags) {
        $detector = new finfo($flags);
        var_dump($detector->file($path), $detector->buffer(''));
    }
    var_dump(mime_content_type($path));
} finally {
    unlink($path);
}
