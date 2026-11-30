<?php
// requires: session

$dir = sys_get_temp_dir() . '/session-write-' . bin2hex(random_bytes(8));
mkdir($dir);
$id = 'repeated-write';
$file = "$dir/sess_$id";
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('session.gc_probability', '0');

try {
    $handler = new SessionHandler();
    session_set_save_handler($handler);
    session_id($id);
    session_start();
    var_dump($handler->write($id, 'key|s:10:"long value";'));
    var_dump($handler->write($id, 'key|s:1:"x";'));
    session_abort();

    session_start(['read_and_close' => true]);
    var_dump($_SESSION, file_get_contents($file));
} finally {
    if (session_status() === PHP_SESSION_ACTIVE) {
        session_abort();
    }
    if (is_file($file)) {
        unlink($file);
    }
    rmdir($dir);
}
