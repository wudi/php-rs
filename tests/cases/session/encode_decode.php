<?php
// session_encode()/session_decode() round-trip for the three serializers
$dir = sys_get_temp_dir() . '/php-rs-session-enc-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
foreach (['php', 'php_binary', 'php_serialize'] as $ser) {
    ini_set('session.serialize_handler', $ser);
    session_id('enc' . substr(md5($ser), 0, 8));
    session_start();
    $_SESSION = ['a' => 1, 'b' => 'two', 'c' => [3, 4], 'd' => true, 'e' => 1.5, 'f' => null];
    $data = session_encode();
    echo $ser, ': ', $data, "\n";
    $_SESSION = [];
    var_dump(session_decode($data));
    var_dump($_SESSION);
    session_destroy();
}
@rmdir($dir);
