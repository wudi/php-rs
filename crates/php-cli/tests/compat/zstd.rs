//! Observations from PHP 8.5 with the zstd 0.20.0 extension under -n.

#[test]
fn errors() {
    super::Case::new("zstd/errors.php", r#"<?php
var_dump(zstd_compress('x', 23));
var_dump(zstd_uncompress('xxxx'));
var_dump(zstd_uncompress(''));
"#)
        .check(r#"
Warning: zstd_compress(): compression level (23) must be within 1..22 or smaller then 0 in Standard input code on line 2
bool(false)

Warning: zstd_uncompress(): it was not compressed by zstd in Standard input code on line 3
bool(false)

Warning: zstd_uncompress(): it was not compressed by zstd in Standard input code on line 4
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn nested_url() {
    super::Case::new(
        "zstd/nested_url.php",
        r#"<?php
$prev = ini_set('allow_url_fopen', '0');
var_dump(@fopen('compress.zstd://https://example.com/x.zst', 'rb'));
var_dump(@file_get_contents('compress.zstd://http://example.com/x.zst'));
ini_set('allow_url_fopen', $prev === false ? '1' : $prev);

$basedir = sys_get_temp_dir();
$prev = ini_set('open_basedir', $basedir);
var_dump(@fopen('compress.zstd:///etc/passwd', 'rb'));
ini_set('open_basedir', $prev === false ? '' : $prev);
?>
"#,
    )
    .check(
        r#"bool(false)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn output_compression() {
    super::Case::new("zstd/output_compression.php", r#"<?php
// Serve one page with output compression and decode the response.
$root = sys_get_temp_dir();
file_put_contents("$root/index.php", '<?php echo str_repeat("hello ", 100);');
$probe = stream_socket_server("tcp://127.0.0.1:0");
$address = stream_socket_get_name($probe, false);
fclose($probe);
$server = proc_open(
    [PHP_BINARY, "-n", "-d", "zstd.output_compression=1", "-S", $address, "-t", $root],
    [0 => ["file", "/dev/null", "r"], 1 => ["file", "/dev/null", "w"], 2 => ["file", "/dev/null", "w"]],
    $pipes
);
try {
    for ($i = 0; $i < 200 && !($conn = @stream_socket_client("tcp://$address")); $i++) {
        usleep(20000);
    }
    fclose($conn);
    foreach (["zstd", "identity"] as $accept) {
        $conn = stream_socket_client("tcp://$address");
        fwrite($conn, "GET / HTTP/1.0\r\nHost: localhost\r\nAccept-Encoding: $accept\r\nConnection: close\r\n\r\n");
        [$head, $body] = explode("\r\n\r\n", stream_get_contents($conn), 2);
        fclose($conn);
        if (preg_match('/^content-encoding: *(\S+)/mi', $head, $m)) {
            echo $m[1], " ";
            $body = zstd_uncompress($body);
        } else {
            echo "plain ";
        }
        var_dump($body === str_repeat("hello ", 100));
    }
} finally {
    proc_terminate($server);
    proc_close($server);
}
"#)
        .check(r#"zstd bool(true)
plain bool(true)
"#.as_bytes(), 0);
}

#[test]
fn roundtrip() {
    super::Case::new("zstd/roundtrip.php", r#"<?php
$small = "A small string to compress\n";
$packed = zstd_compress($small);
var_dump(bin2hex($packed));
var_dump(zstd_uncompress($packed) === $small);
var_dump(bin2hex(zstd_compress('')));
var_dump(zstd_uncompress(zstd_compress('')) === '');
var_dump(zstd_decompress($packed) === $small);
var_dump(Zstd\compress($small) === $packed);
var_dump(Zstd\uncompress($packed) === $small);

$ctx = zstd_compress_init();
$inc = zstd_compress_add($ctx, 'Hello, ', false);
$inc .= zstd_compress_add($ctx, 'World!', false);
$inc .= zstd_compress_add($ctx, '', true);
var_dump(zstd_uncompress($inc));
$uctx = zstd_uncompress_init();
var_dump(zstd_uncompress_add($uctx, substr($inc, 0, 5)) . zstd_uncompress_add($uctx, substr($inc, 5)));

$dict = str_repeat('xyz', 40);
$dc = zstd_compress('payload payload', 5, $dict);
var_dump(zstd_uncompress($dc, $dict));
var_dump(zstd_compress_dict('payload payload', $dict, 5) === $dc);

try {
    new Zstd\Compress\Context();
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}

var_dump(ZSTD_COMPRESS_LEVEL_MIN, ZSTD_COMPRESS_LEVEL_MAX, ZSTD_COMPRESS_LEVEL_DEFAULT);
"#)
        .check(r#"string(72) "28b52ffd201bd900004120736d616c6c20737472696e6720746f20636f6d70726573730a"
bool(true)
string(18) "28b52ffd2000010000"
bool(true)
bool(true)
bool(true)
bool(true)
string(13) "Hello, World!"
string(13) "Hello, World!"
string(15) "payload payload"
bool(true)
Cannot directly construct Zstd\Compress\Context, use zstd_compress_init() instead
int(1)
int(22)
int(3)
"#.as_bytes(), 0);
}

#[test]
fn streams() {
    super::Case::new(
        "zstd/streams.php",
        r#"<?php
$dir = sys_get_temp_dir() . '/phprs_zstd_' . getmypid();
@mkdir($dir);
$file = $dir . '/a.zst';
$plain = str_repeat("compress.zstd stream\n", 200);

var_dump(file_put_contents('compress.zstd://' . $file, $plain) === strlen($plain));
var_dump(is_file($file) && filesize($file) > 1 && filesize($file) < strlen($plain));
var_dump(file_get_contents('compress.zstd://' . $file) === $plain);

$fp = fopen('compress.zstd://' . $file, 'w');
fwrite($fp, substr($plain, 0, 100));
fflush($fp);
fwrite($fp, substr($plain, 100));
fclose($fp);
var_dump(file_get_contents('compress.zstd://' . $file) === $plain);

$empty = zstd_compress('');
var_dump(zstd_uncompress($empty) === '');
$frame = zstd_compress('abc');
var_dump(zstd_uncompress($frame . zstd_compress('next')) === 'abc');

$big = random_bytes(131073);
var_dump(zstd_uncompress(zstd_compress($big)) === $big);

@unlink($file);
@rmdir($dir);
?>
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
