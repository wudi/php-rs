//! Observations from PHP 8.5 with the brotli 0.21.1 extension under -n.

#[test]
fn dictionary() {
    super::Case::new(
        "brotli/dictionary.php",
        r#"<?php
$plain = str_repeat("dictionary payload ", 40);
$dict = str_repeat("dictionary ", 20);
var_dump(BROTLI_DICTIONARY_SUPPORT, BROTLI_VERSION_NUMBER, BROTLI_VERSION_TEXT);
$packed = brotli_compress($plain, BROTLI_COMPRESS_LEVEL_DEFAULT, BROTLI_GENERIC, $dict);
var_dump(brotli_uncompress($packed, $dict) === $plain);
var_dump(brotli_uncompress($packed) === $plain);
?>
"#,
    )
    .check(
        r#"bool(true)
int(16785409)
string(5) "1.2.1"
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dictionary_after_window_wrap() {
    // The reference encoder uses the shared prefix after 4 MiB of output.
    super::Case::new(
        "brotli/dictionary_after_window_wrap.php",
        r#"<?php
$dict = 'The quick brown fox jumps over the lazy dog and another sentence in the dictionary.';
$plain = str_repeat('abc123', 720000) . $dict . $dict . 'The quick brown fox jumped over a dictionary.';
$packed = hex2bin('9bd2eb4148c401c7902ba4850d38114925516ba56122472db176c61fad78905350d63e02002b5b3ee400');
var_dump(brotli_uncompress($packed, $dict) === $plain);
$ctx = brotli_uncompress_init(substr('!' . $dict, 1));
unset($dict);
$out = '';
foreach (str_split($packed, 1) as $byte) {
    $out .= brotli_uncompress_add($ctx, $byte, BROTLI_PROCESS);
}
var_dump($out === $plain, brotli_uncompress_add($ctx, '', BROTLI_FINISH));
"#,
    )
    .check(b"bool(true)\nbool(true)\nstring(0) \"\"\n", 0);
}

#[test]
fn large_window_with_full_output_block() {
    // Encoded with the reference library's large-window mode and lgwin=25.
    super::Case::new(
        "brotli/large_window_with_full_output_block.php",
        r#"<?php
$packed = hex2bin('1159fc3f00900e131b2313a70580ed010036');
var_dump(brotli_uncompress($packed) === str_repeat('abcd', 1024));
var_dump(@brotli_uncompress(substr($packed, 0, -1)));
"#,
    )
    .check(b"bool(true)\nbool(false)\n", 0);
}

#[test]
fn dictionary_flush_and_finish() {
    super::Case::new(
        "brotli/dictionary_flush_and_finish.php",
        r#"<?php
$dict = str_repeat("dictionary ", 20);
$encoder = brotli_compress_init(11, BROTLI_TEXT, $dict);
$decoder = brotli_uncompress_init($dict);
$part = str_repeat("dictionary payload ", 40);
$first = brotli_compress_add($encoder, $part, BROTLI_FLUSH);
var_dump(brotli_uncompress_add($decoder, $first) === $part);
$last = brotli_compress_add($encoder, 'tail', BROTLI_FINISH);
var_dump(brotli_uncompress_add($decoder, $last, BROTLI_FINISH));
var_dump(brotli_compress_add($encoder, '', BROTLI_FINISH));
var_dump(@brotli_compress_add($encoder, 'more', BROTLI_PROCESS));
var_dump(@brotli_uncompress($first, $dict));
var_dump(brotli_uncompress($first . $last . '!', $dict) === $part . 'tail');
var_dump(brotli_uncompress(brotli_compress('', 0, BROTLI_GENERIC, ''), ''));
"#,
    )
    .check(
        b"bool(true)\nstring(4) \"tail\"\nstring(0) \"\"\nbool(false)\nbool(false)\nbool(true)\nstring(0) \"\"\n",
        0,
    );
}

#[test]
fn partial_finish_and_trailing_input() {
    super::Case::new(
        "brotli/partial_finish_and_trailing_input.php",
        r#"<?php
$encoder = brotli_compress_init();
$packed = brotli_compress_add($encoder, 'abcd', BROTLI_PROCESS);
var_dump(brotli_compress_add($encoder, '', BROTLI_FLUSH));
$packed .= brotli_compress_add($encoder, '', BROTLI_FINISH);
$decoder = brotli_uncompress_init();
var_dump(brotli_uncompress_add($decoder, substr($packed, 0, 2), BROTLI_FINISH));
var_dump(brotli_uncompress_add($decoder, substr($packed, 2), BROTLI_FINISH));
$both = $packed . brotli_compress('next');
var_dump(brotli_uncompress($both));
$file = sys_get_temp_dir() . '/first_' . getmypid() . '.br';
file_put_contents($file, $both);
try {
    var_dump(file_get_contents('compress.brotli://' . $file));
} finally {
    unlink($file);
}
"#,
    )
    .check(
        b"string(0) \"\"\nstring(0) \"\"\nstring(4) \"abcd\"\nstring(4) \"abcd\"\nstring(4) \"abcd\"\n",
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
fn stream_short_reads() {
    super::Case::new(
        "brotli/stream_short_reads.php",
        r#"<?php
$packed = brotli_compress('abcd');
$file = sys_get_temp_dir() . '/short_' . getmypid() . '.br';
try {
    foreach ([$packed . '!', substr($packed, 0, -1), "\xff\xff\xff", ''] as $data) {
        file_put_contents($file, $data);
        $f = fopen('compress.brotli://' . $file, 'rb');
        var_dump(fread($f, 2), fread($f, 4), fread($f, 4), feof($f));
        fclose($f);
    }
} finally {
    unlink($file);
}
"#,
    )
    .check(
        br#"string(2) "ab"
string(2) "cd"
string(0) ""
bool(false)
string(0) ""
bool(false)
bool(false)
bool(false)
string(0) ""
string(0) ""
string(0) ""
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
"#,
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
$ctx = stream_context_create(['brotli' => ['dict' => $plain, 'level' => 11]]);
$fp = fopen('compress.brotli://' . $file, 'w', false, $ctx);
fwrite($fp, $plain);
fflush($fp);
fwrite($fp, 'tail');
fclose($fp);
var_dump(brotli_uncompress(file_get_contents($file), $plain) === $plain . 'tail');
var_dump(file_get_contents('compress.brotli://' . $file, false, $ctx) === $plain . 'tail');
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
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
