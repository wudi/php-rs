#[cfg(feature = "ftp-tls")]
#[test]
fn api() {
    super::Case::new("ftp/api.php", r#"<?php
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
"#)
        .check(r#"Error: Cannot directly construct FTP\Connection, use ftp_connect() or ftp_ssl_connect() instead
bool(true)
string(3) "ftp"
int(1)
int(1)
int(2)
int(2)
int(-1)
int(0)
int(1)
int(2)
int(0)
int(1)
int(2)
ValueError: ftp_connect(): Argument #3 ($timeout) must be greater than 0
ValueError: ftp_connect(): Argument #3 ($timeout) must be greater than 0
ValueError: ftp_connect(): Argument #3 ($timeout) must be less than 18446744073709
ValueError: ftp_ssl_connect(): Argument #3 ($timeout) must be less than 18446744073709

Warning: ftp_connect(): php_network_getaddresses: getaddrinfo for totes.invalid failed: nodename nor servname provided, or not known in Standard input code on line 26
bool(false)
bool(false)
TypeError: ftp_login(): Argument #1 ($ftp) must be of type FTP\Connection, resource given
TypeError: ftp_pwd(): Argument #1 ($ftp) must be of type FTP\Connection, resource given
TypeError: ftp_close(): Argument #1 ($ftp) must be of type FTP\Connection, resource given
TypeError: ftp_set_option(): Argument #1 ($ftp) must be of type FTP\Connection, resource given
TypeError: ftp_get_option(): Argument #1 ($ftp) must be of type FTP\Connection, resource given
"#.as_bytes(), 0);
}

#[test]
fn protocol() {
    super::Case::new(
        "ftp/protocol.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"bool(true)

Warning: ftp_login(): nope in Standard input code on line 43
bool(false)
int(3)
string(7) "214-two"
string(7) "214 end"
string(4) "UNIX"
string(4) "/srv"

Warning: ftp_exec(): nope in Standard input code on line 50
bool(false)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
