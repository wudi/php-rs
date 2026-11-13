<?php
if (PHP_OS_FAMILY === 'Windows') {
    return;
}

foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE, FILEINFO_MIME_ENCODING, FILEINFO_MIME,
          FILEINFO_APPLE, FILEINFO_EXTENSION] as $flags) {
    var_dump((new finfo($flags))->file('/dev/null'));
}

$path = tempnam(sys_get_temp_dir(), 'finfo-local');
unlink($path);
$socket = stream_socket_server('unix://' . $path);
try {
    set_error_handler(function ($severity, $message) use ($path) {
        echo str_replace($path, '<socket>', $message), "\n";
    });
    try {
        var_dump((new finfo())->file($path), mime_content_type($path));
    } finally {
        restore_error_handler();
    }
} finally {
    fclose($socket);
    unlink($path);
}
