<?php
// ext/ftp's API surface and argument validation (no server needed).
// requires: ftp
function show(callable $f) {
    try {
        var_dump($f());
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}

show(fn() => new FTP\Connection());
$r = new ReflectionClass('FTP\Connection');
var_dump($r->isFinal(), $r->getExtensionName());

foreach ([FTP_ASCII, FTP_TEXT, FTP_BINARY, FTP_IMAGE, FTP_AUTORESUME,
          FTP_TIMEOUT_SEC, FTP_AUTOSEEK, FTP_USEPASVADDRESS,
          FTP_FAILED, FTP_FINISHED, FTP_MOREDATA] as $c) {
    var_dump($c);
}

show(fn() => ftp_connect('127.0.0.1', 21, 0));
show(fn() => ftp_connect('127.0.0.1', 21, -3));
show(fn() => ftp_connect('127.0.0.1', 21, PHP_INT_MAX));
show(fn() => ftp_ssl_connect('127.0.0.1', 21, PHP_INT_MAX));
show(fn() => ftp_connect('totes.invalid'));
show(fn() => ftp_connect('127.0.0.1', 1, 1));

// a stream resource in place of FTP\Connection is the ZPP TypeError
$f = tmpfile();
show(fn() => ftp_login($f, 'u', 'p'));
show(fn() => ftp_pwd($f));
show(fn() => ftp_close($f));
show(fn() => ftp_set_option($f, FTP_TIMEOUT_SEC, 5));
show(fn() => ftp_get_option($f, FTP_TIMEOUT_SEC));
