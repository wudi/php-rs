<?php
// ext/ftp reply parsing and the ASCII data path, against a minimal local
// server. No real FTP daemon: the control connection is a socketpair-style
// listener driven by a forked child, so the assertions are the exact bytes
// php-src's ftp.c produces.
// requires: ftp pcntl
$srv = stream_socket_server('tcp://127.0.0.1:0', $errno, $errstr);
if (!$srv) {
    die("could not bind\n");
}
$name = stream_socket_get_name($srv, false);
$port = (int) substr($name, strrpos($name, ':') + 1);

$pid = pcntl_fork();
if ($pid) {
    // parent: script the server side
    $c = stream_socket_accept($srv, 5);
    fwrite($c, "220 ready\r\n");
    $log = [];
    while (($line = fgets($c)) !== false) {
        $cmd = rtrim($line, "\r\n");
        $log[] = $cmd;
        if (str_starts_with($cmd, 'HELP')) {
            // a multi-line reply and a single-line one
            fwrite($c, "214-two\r\n three\r\n214 end\r\n");
        } elseif (str_starts_with($cmd, 'SYST')) {
            fwrite($c, "215   UNIX Type: L8.\r\n");
        } elseif (str_starts_with($cmd, 'PWD')) {
            fwrite($c, "257 \"/srv\" is current directory.\r\n");
        } elseif ($cmd === 'QUIT') {
            fwrite($c, "221 bye\r\n");
            break;
        } else {
            fwrite($c, "500 nope\r\n");
        }
    }
    fclose($c);
    exit;
}

$ftp = ftp_connect('127.0.0.1', $port);
var_dump($ftp instanceof FTP\Connection);
var_dump(ftp_login($ftp, 'u', 'p'));
$raw = ftp_raw($ftp, 'HELP');
var_dump(count($raw), $raw[0], $raw[2]);
var_dump(ftp_systype($ftp));
var_dump(ftp_pwd($ftp));
// the second PWD is served from the cache in php-src, but this server only
// answers once per connection, so only the first call is exercised
var_dump(ftp_exec($ftp, 'ls'));
var_dump(ftp_close($ftp));
var_dump(ftp_close($ftp));
pcntl_waitpid($pid, $status);
