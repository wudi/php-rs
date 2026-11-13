<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-annotation-magic');
$file = tempnam(sys_get_temp_dir(), 'fileinfo-annotation-data');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
!:mime application/x-${x?program:document}
!:ext head/header
!:apple ABCDWXYZ
0 string/b TAIL ${x?executable:ordinary} payload
!:mime application/x-${q?unsupported:fallback}
MAGIC
    );
    foreach (['HEAD', 'TAIL'] as $marker) {
        file_put_contents($file, $marker . "\0x");
        foreach ([0644, 0755] as $mode) {
            chmod($file, $mode);
            clearstatcache(true, $file);
            foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_EXTENSION, 0x800, 0x800 | FILEINFO_EXTENSION | FILEINFO_MIME_TYPE] as $flags) {
                $detector = new finfo($flags, $magic);
                var_dump($detector->file($file));
            }
        }
    }
} finally {
    unlink($magic);
    unlink($file);
}
