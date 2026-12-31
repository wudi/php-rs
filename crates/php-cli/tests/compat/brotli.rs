//! Observations from PHP 8.5 with the brotli 0.21.1 extension under -n.

#[test]
fn dictionary() {
    super::Case::new(
        "brotli/dictionary.php",
        r#"<?php
$plain = str_repeat("dictionary payload ", 40);
$dict = str_repeat("dictionary ", 20);
var_dump(BROTLI_DICTIONARY_SUPPORT);
$packed = brotli_compress($plain, BROTLI_COMPRESS_LEVEL_DEFAULT, BROTLI_GENERIC, $dict);
var_dump(brotli_uncompress($packed, $dict) === $plain);
var_dump(brotli_uncompress($packed) === $plain);
?>
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::Case::new("brotli/errors.php", r#"<?php
var_dump(brotli_compress('x', 20));
var_dump(brotli_compress('x', 11, 3));
var_dump(brotli_uncompress(''));
var_dump(brotli_uncompress('not brotli'));
"#)
        .check(r#"
Warning: brotli_compress(): failed to compression level (20): must be within 0..11 in Standard input code on line 2
bool(false)

Warning: brotli_compress(): failed to compression mode (3): must be BROTLI_GENERIC(0)|BROTLI_TEXT(1)|BROTLI_FONT(2) in Standard input code on line 3
bool(false)

Warning: brotli_uncompress(): failed to uncompress in Standard input code on line 4
bool(false)

Warning: brotli_uncompress(): failed to uncompress in Standard input code on line 5
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn nested_url() {
    super::Case::new(
        "brotli/nested_url.php",
        r#"<?php
$prev = ini_set('allow_url_fopen', '0');
var_dump(@fopen('compress.brotli://https://example.com/x.br', 'rb'));
var_dump(@file_get_contents('compress.brotli://http://example.com/x.br'));
ini_set('allow_url_fopen', $prev === false ? '1' : $prev);

$basedir = sys_get_temp_dir();
$prev = ini_set('open_basedir', $basedir);
var_dump(@fopen('compress.brotli:///etc/passwd', 'rb'));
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
    super::Case::new("brotli/output_compression.php", r#"<?php
// Serve one page with output compression and decode the response.
$root = sys_get_temp_dir();
file_put_contents("$root/index.php", '<?php echo str_repeat("hello ", 100);');
$probe = stream_socket_server("tcp://127.0.0.1:0");
$address = stream_socket_get_name($probe, false);
fclose($probe);
$server = proc_open(
    [PHP_BINARY, "-n", "-d", "brotli.output_compression=1", "-S", $address, "-t", $root],
    [0 => ["file", "/dev/null", "r"], 1 => ["file", "/dev/null", "w"], 2 => ["file", "/dev/null", "w"]],
    $pipes
);
try {
    for ($i = 0; $i < 200 && !($conn = @stream_socket_client("tcp://$address")); $i++) {
        usleep(20000);
    }
    fclose($conn);
    foreach (["br", "identity"] as $accept) {
        $conn = stream_socket_client("tcp://$address");
        fwrite($conn, "GET / HTTP/1.0\r\nHost: localhost\r\nAccept-Encoding: $accept\r\nConnection: close\r\n\r\n");
        [$head, $body] = explode("\r\n\r\n", stream_get_contents($conn), 2);
        fclose($conn);
        if (preg_match('/^content-encoding: *(\S+)/mi', $head, $m)) {
            echo $m[1], " ";
            $body = brotli_uncompress($body);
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
        .check(r#"br bool(true)
plain bool(true)
"#.as_bytes(), 0);
}

#[test]
fn roundtrip() {
    super::Case::new(
        "brotli/roundtrip.php",
        r#"<?php
$plain = 'hello world hello world';
foreach ([0, 6, 11] as $level) {
    $packed = brotli_compress($plain, $level);
    var_dump(brotli_uncompress($packed) === $plain);
}
var_dump(bin2hex(brotli_compress('')));
var_dump(brotli_uncompress(brotli_compress('')) === '');
var_dump(Brotli\uncompress(Brotli\compress($plain)) === $plain);

$ctx = brotli_compress_init();
$inc = brotli_compress_add($ctx, 'Hello, ');
$inc .= brotli_compress_add($ctx, 'World!');
$inc .= brotli_compress_add($ctx, '', BROTLI_FINISH);
var_dump(brotli_uncompress($inc));

$uctx = brotli_uncompress_init();
$out = brotli_uncompress_add($uctx, substr($inc, 0, 4));
$out .= brotli_uncompress_add($uctx, substr($inc, 4));
$out .= brotli_uncompress_add($uctx, '', BROTLI_FINISH);
var_dump($out);

try {
    new Brotli\Compress\Context();
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}

var_dump(BROTLI_GENERIC, BROTLI_COMPRESS_LEVEL_DEFAULT, BROTLI_FLUSH, BROTLI_FINISH);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
string(2) "3b"
bool(true)
bool(true)
string(13) "Hello, World!"
string(13) "Hello, World!"
Cannot directly construct Brotli\Compress\Context, use brotli_compress_init() instead
int(0)
int(11)
int(1)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn streams() {
    super::Case::new(
        "brotli/streams.php",
        r#"<?php
$dir = sys_get_temp_dir() . '/phprs_brotli_' . getmypid();
@mkdir($dir);
$file = $dir . '/a.br';
$plain = str_repeat("compress.brotli stream\n", 200);

var_dump(file_put_contents('compress.brotli://' . $file, $plain) === strlen($plain));
var_dump(is_file($file) && filesize($file) > 1 && filesize($file) < strlen($plain));
var_dump(file_get_contents('compress.brotli://' . $file) === $plain);

$fp = fopen('compress.brotli://' . $file, 'w');
fwrite($fp, substr($plain, 0, 100));
fflush($fp);
fwrite($fp, substr($plain, 100));
fclose($fp);
var_dump(file_get_contents('compress.brotli://' . $file) === $plain);
?>
<?php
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
"#
        .as_bytes(),
        0,
    );
}
