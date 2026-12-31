#[test]
fn const_expr_error_location() {
    super::assert_php(
        r#"<?php
// ast.c:569: evaluating a constant expression reports the declaring
// class's file and the AST's own line, names the class as written, and adds
// a [constant expression] frame for the point the fetch happened at
// (bug77664).
class ErrorWrapper
{
    public $context;
    public $var = self::INVALID;
}
stream_wrapper_register('error', ErrorWrapper::class);
try {
    file_get_contents('error://test');
} catch (Error $e) {
    echo $e->getMessage(), ' @', $e->getLine(), "\n";
    print_r($e->getTrace());
}
class C
{
    const A = 1
        % 0;
}
try {
    var_dump(C::A);
} catch (Error $e) {
    echo $e->getMessage(), ' @', $e->getLine(), "\n";
    print_r($e->getTrace());
}
"#,
        r#"Undefined constant self::INVALID @9
Array
(
    [0] => Array
        (
            [file] => /case.php
            [line] => 13
            [function] => [constant expression]
        )

    [1] => Array
        (
            [file] => /case.php
            [line] => 13
            [function] => file_get_contents
            [args] => Array
                (
                    [0] => error://test
                )

        )

)
Modulo by zero @20
Array
(
    [0] => Array
        (
            [file] => /case.php
            [line] => 24
            [function] => [constant expression]
        )

)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn csv() {
    super::assert_php(
        r#"<?php
// fgetcsv / fputcsv / str_getcsv

// fputcsv quoting rules
$m = fopen('php://memory', 'w+');
fputcsv($m, ['plain', 'with,comma', 'with"quote', "with\nnewline", "with\ttab", 'with space']);
fputcsv($m, ['a', 'b'], ';', "'");
fputcsv($m, [1.5, true, null, '']);
rewind($m);
echo stream_get_contents($m);
fclose($m);

// fputcsv custom escape and eol
$m = fopen('php://memory', 'w+');
fputcsv($m, ['x\\y'], ',', '"', '\\', ";\n");
fputcsv($m, ['p'], ',', '"', '', "\r\n");
rewind($m);
echo stream_get_contents($m);
fclose($m);

// fputcsv errors
$m = fopen('php://memory', 'w+');
try { fputcsv($m, ['a'], 'ab'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fputcsv($m, ['a'], ',', 'cd'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fputcsv($m, ['a'], ',', '"', "\\x"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
fclose($m);

// fgetcsv basics
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b,c\n1,\"2\",3\n\"x,y\",z\n\"he\"\"llo\",w\n\"es\\\"c\",v\n\"multi\nline\",u\n");
rewind($m);
while (($r = fgetcsv($m)) !== false) { var_dump($r); }
fclose($m);

// fgetcsv: blank line yields [null]
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b\n\n\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: trailing empty fields
$m = fopen('php://memory', 'w+');
fwrite($m, "a,b,\n,\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: length truncates the read line
$m = fopen('php://memory', 'w+');
fwrite($m, "aaa,bbb\ncc\ndd\n");
rewind($m);
var_dump(fgetcsv($m, 3));
var_dump(fgetcsv($m, 4));
var_dump(fgetcsv($m, null));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: custom separator/enclosure
$m = fopen('php://memory', 'w+');
fwrite($m, "a;b\n\"x;y\";z\n");
rewind($m);
var_dump(fgetcsv($m, null, ';'));
fclose($m);

// fgetcsv: escape disabled ("" style), escape enabled
$m = fopen('php://memory', 'w+');
fwrite($m, "\"a\"\"b\",c\n\"a\"\"b\",c\n");
rewind($m);
var_dump(fgetcsv($m, null, ',', '"', ''));
var_dump(fgetcsv($m, null, ',', '"', '\\'));
fclose($m);

// fgetcsv: whitespace before an enclosure is skipped
$m = fopen('php://memory', 'w+');
fwrite($m, "   \"a b\",c\n\t\"x\",y\n");
rewind($m);
var_dump(fgetcsv($m));
var_dump(fgetcsv($m));
fclose($m);

// fgetcsv: parameter errors
$m = fopen('php://memory', 'w+');
try { fgetcsv($m, -1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, ',', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, null, ',', '"', "\\x"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { fgetcsv($m, PHP_INT_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
fclose($m);

// str_getcsv
var_dump(str_getcsv('a,b,c'));
var_dump(str_getcsv('"x,y",z', ',', '"', '\\'));
var_dump(str_getcsv('a;b', ';'));
var_dump(str_getcsv(''));
var_dump(str_getcsv('"unterminated,enclosure'));
var_dump(str_getcsv('a,b,', ',', '"', ''));
var_dump(str_getcsv('a\\"b,c', ',', '"', '\\'));
try { str_getcsv('a', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { str_getcsv('a', ',', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { str_getcsv('a', ',', '"', 'zz'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// fputcsv with an empty array
$m = fopen('php://memory', 'w+');
var_dump(fputcsv($m, []));
rewind($m);
var_dump(ftell($m), stream_get_contents($m));
fclose($m);
"#,
        b"\nDeprecated: fputcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 6\n\nDeprecated: fputcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 7\n\nDeprecated: fputcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 8\nplain,\"with,comma\",\"with\"\"quote\",\"with\nnewline\",\"with\ttab\",\"with space\"\na;b\n1.5,1,,\n\"x\\y\";\np\r\nfputcsv(): Argument #3 ($separator) must be a single character\nfputcsv(): Argument #4 ($enclosure) must be a single character\nfputcsv(): Argument #5 ($escape) must be empty or a single character\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(3) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(1) \"c\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(3) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(1) \"2\"\n  [2]=>\n  string(1) \"3\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(2) {\n  [0]=>\n  string(3) \"x,y\"\n  [1]=>\n  string(1) \"z\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(2) {\n  [0]=>\n  string(6) \"he\"llo\"\n  [1]=>\n  string(1) \"w\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(2) {\n  [0]=>\n  string(5) \"es\\\"c\"\n  [1]=>\n  string(1) \"v\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\narray(2) {\n  [0]=>\n  string(10) \"multi\nline\"\n  [1]=>\n  string(1) \"u\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 32\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 39\narray(2) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 40\narray(1) {\n  [0]=>\n  NULL\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 41\narray(1) {\n  [0]=>\n  NULL\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 42\nbool(false)\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 49\narray(3) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(0) \"\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 50\narray(2) {\n  [0]=>\n  string(0) \"\"\n  [1]=>\n  string(0) \"\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 57\narray(1) {\n  [0]=>\n  string(3) \"aaa\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 58\narray(2) {\n  [0]=>\n  string(0) \"\"\n  [1]=>\n  string(3) \"bbb\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 59\narray(1) {\n  [0]=>\n  NULL\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 60\narray(1) {\n  [0]=>\n  string(2) \"cc\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 67\narray(2) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n}\narray(2) {\n  [0]=>\n  string(3) \"a\"b\"\n  [1]=>\n  string(1) \"c\"\n}\narray(2) {\n  [0]=>\n  string(3) \"a\"b\"\n  [1]=>\n  string(1) \"c\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 82\narray(2) {\n  [0]=>\n  string(3) \"a b\"\n  [1]=>\n  string(1) \"c\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 83\narray(2) {\n  [0]=>\n  string(1) \"x\"\n  [1]=>\n  string(1) \"y\"\n}\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 88\nfgetcsv(): Argument #2 ($length) must be between 0 and 9223372036854775806\nfgetcsv(): Argument #3 ($separator) must be a single character\nfgetcsv(): Argument #4 ($enclosure) must be a single character\nfgetcsv(): Argument #5 ($escape) must be empty or a single character\n\nDeprecated: fgetcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 92\nfgetcsv(): Argument #2 ($length) must be between 0 and 9223372036854775806\n\nDeprecated: str_getcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 96\narray(3) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(1) \"c\"\n}\narray(2) {\n  [0]=>\n  string(3) \"x,y\"\n  [1]=>\n  string(1) \"z\"\n}\n\nDeprecated: str_getcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 98\narray(2) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n}\n\nDeprecated: str_getcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 99\narray(1) {\n  [0]=>\n  NULL\n}\n\nDeprecated: str_getcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 100\narray(1) {\n  [0]=>\n  string(22) \"unterminated,enclosure\"\n}\narray(3) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(0) \"\"\n}\narray(2) {\n  [0]=>\n  string(4) \"a\\\"b\"\n  [1]=>\n  string(1) \"c\"\n}\nstr_getcsv(): Argument #2 ($separator) must be a single character\nstr_getcsv(): Argument #3 ($enclosure) must be a single character\nstr_getcsv(): Argument #4 ($escape) must be empty or a single character\n\nDeprecated: fputcsv(): the $escape parameter must be provided as its default value will change in /case.php on line 109\nint(1)\nint(0)\nstring(1) \"\n\"\n",
        0,
    );
}

#[test]
fn data_mediatype() {
    super::assert_php(
        r#"<?php
// memory.c:693: a second "mediatype" parameter never overwrites the first, so
// the real media type cannot be forged from the query part.
$f = fopen('data:text/plain;z=y;mediatype=wut?,abc', 'r');
$m = stream_get_meta_data($f);
var_dump($m['mediatype'], $m['z'], $m['wrapper_type']);
"#,
        b"string(10) \"text/plain\"\nstring(1) \"y\"\nstring(7) \"RFC2397\"\n",
        0,
    );
}

#[test]
fn data_seek_fail() {
    super::assert_php(
        r#"<?php
// a data:/php://temp seek delegates to the inner memory stream with SEEK_SET,
// which streams.c:1438 rejects before the op: the position stays put. A
// php://memory stream itself resets it (memory.c:149).
foreach (["data:,012345", "php://temp", "php://memory"] as $url) {
    $f = fopen($url, "r+");
    if (str_contains($url, "temp")) {
        fwrite($f, "012345");
    }
    fseek($f, 2, SEEK_SET);
    var_dump($url, fseek($f, -10, SEEK_CUR), ftell($f), fgetc($f));
}
"#,
        r#"string(12) "data:,012345"
int(-1)
int(2)
string(1) "2"
string(10) "php://temp"
int(-1)
int(2)
string(1) "2"
string(12) "php://memory"
int(-1)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn filter_fatal_copy() {
    super::assert_php(
        r#"<?php
// bug78506: a filter that returns PSFS_ERR_FATAL borks the source stream, and
// stream_copy_to_stream reports the read failure as false (streams.c:1822).
class MyFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        stream_bucket_make_writeable($in);
        return PSFS_ERR_FATAL;
    }
}
stream_filter_register('fatalcopy', MyFilter::class);
$src = fopen('php://memory', 'rb+');
fwrite($src, 'Test data');
rewind($src);
stream_filter_prepend($src, 'fatalcopy', STREAM_FILTER_READ);
var_dump(stream_copy_to_stream($src, fopen('php://memory', 'wb')));
var_dump(fread($src, 10));
"#,
        b"bool(false)\nstring(0) \"\"\n",
        0,
    );
}

#[test]
fn filter_read_flush() {
    super::assert_php(
        r##"<?php
// Read-chain flushing (streams.c:553): the round whose raw read returned
// nothing still runs the chain, php://temp reads greedily so a short chunk
// sets eof, and feof() inside the callback reads the stream's eof state.
class probe extends php_user_filter
{
    private int $n = 0;

    public function filter($in, $out, &$consumed, bool $closing): int
    {
        $this->n++;
        $len = 0;
        while ($b = stream_bucket_make_writeable($in)) {
            $len += $b->datalen;
            $consumed += $b->datalen;
            stream_bucket_append($out, $b);
        }
        printf("#%d len=%d closing=%s feof=%s\n", $this->n, $len,
            $closing ? 'true' : 'false', feof($this->stream) ? 'true' : 'false');
        return PSFS_PASS_ON;
    }
}
stream_filter_register('probe', 'probe');

foreach (['php://memory', 'php://temp'] as $url) {
    foreach ([100, 8300] as $size) {
        echo "$url $size\n";
        $s = fopen($url, 'r+b');
        fwrite($s, str_repeat('a', $size));
        fseek($s, 0, SEEK_SET);
        stream_filter_append($s, 'probe', STREAM_FILTER_READ);
        var_dump(strlen(stream_get_contents($s)));
        fclose($s);
    }
}
"##,
        r#"php://memory 100
#1 len=100 closing=false feof=false
#2 len=0 closing=true feof=false
int(100)
php://memory 8300
#1 len=8192 closing=false feof=false
#2 len=108 closing=false feof=false
#3 len=0 closing=true feof=false
int(8300)
php://temp 100
#1 len=100 closing=true feof=true
int(100)
php://temp 8300
#1 len=8192 closing=false feof=false
#2 len=108 closing=true feof=true
int(8300)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-bz2", feature = "ext-zlib"))]
#[test]
fn filter_register() {
    super::assert_php(
        r#"<?php
// stream_get_filters / stream_filter_register ownership rules
// (user_filters.c:487, :526).
var_dump(stream_get_filters());
// registering an existing built-in factory name fails
var_dump(stream_filter_register('string.rot13', 'stdClass'));
// an empty name or class is a ValueError
foreach ([['', 'X'], ['y', '']] as [$n, $c]) {
    try {
        stream_filter_register($n, $c);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
// a user filter name is listed after the built-ins
var_dump(stream_filter_register('my.filter', 'stdClass'));
var_dump(stream_get_filters());
"#,
        r#"array(9) {
  [0]=>
  string(6) "zlib.*"
  [1]=>
  string(7) "bzip2.*"
  [2]=>
  string(15) "convert.iconv.*"
  [3]=>
  string(12) "string.rot13"
  [4]=>
  string(14) "string.toupper"
  [5]=>
  string(14) "string.tolower"
  [6]=>
  string(9) "convert.*"
  [7]=>
  string(8) "consumed"
  [8]=>
  string(7) "dechunk"
}
bool(false)
stream_filter_register(): Argument #1 ($filter_name) must be a non-empty string
stream_filter_register(): Argument #2 ($class) must be a non-empty string
bool(true)
array(10) {
  [0]=>
  string(6) "zlib.*"
  [1]=>
  string(7) "bzip2.*"
  [2]=>
  string(15) "convert.iconv.*"
  [3]=>
  string(12) "string.rot13"
  [4]=>
  string(14) "string.toupper"
  [5]=>
  string(14) "string.tolower"
  [6]=>
  string(9) "convert.*"
  [7]=>
  string(8) "consumed"
  [8]=>
  string(7) "dechunk"
  [9]=>
  string(9) "my.filter"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn filter_write_fatal() {
    super::assert_php(
        r#"<?php
// A write filter that fails makes fwrite() return false: streams.c:1322
// sets consumed to -1 on PSFS_ERR_FATAL and file.c:1011 returns false.
class FailingFilter extends php_user_filter {
    public function filter($in, $out, &$consumed, bool $closing): int {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
        }
        return PSFS_ERR_FATAL;
    }
}
stream_filter_register('fail.write', FailingFilter::class);

$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'fail.write', STREAM_FILTER_WRITE);
var_dump(fwrite($f, 'hello'));
fclose($f);

// convert.iconv with an invalid UTF-8 byte fails the same way, and the bytes
// already accepted stay in the stream
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.UTF-16BE', STREAM_FILTER_WRITE);
var_dump(fwrite($f, 'ok'));
var_dump(@fwrite($f, "\xFF"));
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);
"#,
        b"bool(false)\nint(2)\nbool(false)\nstring(8) \"006f006b\"\n",
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn iconv_filter() {
    super::assert_php(
        r#"<?php
// convert.iconv.* stream filters (ext/iconv/iconv.c): the incremental codec
// keeps an incomplete multibyte tail as its stub across buckets.
$data = "テスト用のテキストです。iconv stream filter のテスト。\n";
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.SJIS', STREAM_FILTER_WRITE);
fwrite($f, $data);
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);

// read side: SJIS -> UTF-8, one small read at a time so a character can
// straddle two buckets
$sjis = mb_convert_encoding("あいうえお\n", 'SJIS', 'UTF-8');
$f = fopen('php://temp', 'w+b');
fwrite($f, $sjis);
rewind($f);
stream_filter_append($f, 'convert.iconv.SJIS/UTF-8', STREAM_FILTER_READ);
$out = '';
while (!feof($f)) {
    $out .= fread($f, 3);
}
var_dump($out);
fclose($f);

// a character split across two writes is completed by the next bucket
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.UTF-16BE', STREAM_FILTER_WRITE);
fwrite($f, "\xC3");
fwrite($f, "\xA9");
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);

// an unknown charset makes the filter fail to create
var_dump(stream_filter_append(fopen('php://temp', 'w+b'), 'convert.iconv.NOPE/UTF-8'));
"#,
        r#"string(110) "836583588367977082cc8365834c8358836782c582b7814269636f6e762073747265616d2066696c7465722082cc83658358836781420a"
string(16) "あいうえお
"
string(4) "00e9"

Warning: stream_filter_append(): Unable to create or locate filter "convert.iconv.NOPE/UTF-8" in /case.php on line 36
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn is_local() {
    super::assert_php(
        r#"<?php
var_dump(stream_is_local("php://memory"));
var_dump(stream_is_local("file:///tmp/x"));
var_dump(stream_is_local("/tmp/x"));
var_dump(stream_is_local("http://example.com"));
$m = fopen("php://memory", "r");
var_dump(stream_is_local($m));
fclose($m);
"#,
        b"bool(true)\nbool(true)\nbool(true)\nbool(false)\nbool(true)\n",
        0,
    );
}

#[test]
fn no_fclose() {
    super::assert_php(
        r#"<?php
// A user wrapper's read/write/seek/cast run with PHP_STREAM_FLAG_NO_FCLOSE:
// fclose() from inside them only warns (userspace.c:570). stream_flush and
// stream_close do not, so closing from there really closes the stream.
class Bomb
{
    public $context;

    public function stream_open($path, $mode, $options, &$opened_path): bool
    {
        return true;
    }

    public function stream_read(int $count): false|string|null
    {
        global $s;
        fclose($s);
        return "";
    }

    public function stream_eof(): bool
    {
        global $s;
        fclose($s);
        return false;
    }

    public function stream_cast(int $as)
    {
        global $s;
        fclose($s);
        return false;
    }

    public function stream_flush(): bool
    {
        return false;
    }
}

stream_register_wrapper('bomb', Bomb::class);
$s = fopen('bomb://1', 'r');
fread($s, 1);
var_dump(get_resource_type($s));
$arr = [$s];
$empty = [];
try {
    stream_select($arr, $arr, $empty, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(fflush($s));
var_dump(get_resource_type($s), is_resource($s));

// a wrapper with no stream_flush: fflush() still succeeds
class Quiet
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }
}

stream_register_wrapper('quiet', Quiet::class);
$q = fopen('quiet://x', 'r');
var_dump(fflush($q));
var_dump(fwrite($q, "abc"));
"#,
        r#"
Warning: fclose(): cannot close the provided stream, as it must not be manually closed in /case.php on line 17

Warning: fclose(): cannot close the provided stream, as it must not be manually closed in /case.php on line 24
string(6) "stream"

Warning: fclose(): cannot close the provided stream, as it must not be manually closed in /case.php on line 31

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 48

Warning: fclose(): cannot close the provided stream, as it must not be manually closed in /case.php on line 31

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 48
No stream arrays were passed
bool(false)
string(6) "stream"
bool(true)
bool(false)

Warning: fwrite(): Quiet::stream_write is not implemented! in /case.php on line 69
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn owned_get_contents() {
    super::assert_php(
        super::shared::STREAMS_OWNED_GET_CONTENTS,
        r#"0:0:d41d8cd98f00b204e9800998ecf8427e:0
1:1:9dd4e461268c8034f5c8564e155c67a6:1
8191:8191:342ff60c9ff8e747866eb484d8cb564a:8191
8192:8192:51624ac3e35ed6dcedbdc9e6f4b6f235:8192
32742:32742:03c26896b260973a0c6873a07cd31333:32742
32743:32743:02431331b96fc781e75d4fec2dd61c2c:32743
-1:65538:ed31607af073eb7146aa447c84412f34:65538
user:0:0:d41d8cd98f00b204e9800998ecf8427e
user:1:1:9dd4e461268c8034f5c8564e155c67a6
user:8192:8192:51624ac3e35ed6dcedbdc9e6f4b6f235
user:-1:9000:8b05d7d789332e86ad9de9a805a32e4f
["nested","nested","nested"]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn php_filter() {
    super::assert_php(
        r#"<?php
// php://filter/.../resource=... (php_fopen_wrapper.c:330): the resource is
// opened with the same mode and context, then each read=/write=/bare segment
// names filters to append. The outer open makes wrapper_type "PHP".
$f = fopen('php://filter/string.toupper/resource=data:,hello', 'r');
var_dump(fread($f, 100));
$m = stream_get_meta_data($f);
var_dump($m['wrapper_type'], $m['stream_type'], $m['mode'], $m['uri']);
fclose($f);

// a write chain only sees writes, and the mode picks the chains of a bare name
$g = fopen('php://filter/write=string.rot13/resource=php://memory', 'w+');
var_dump(fwrite($g, "abc"));
rewind($g);
var_dump(fread($g, 100));
fclose($g);

$h = fopen('php://filter/read=string.toupper/resource=php://memory', 'w+');
fwrite($h, "abc");
rewind($h);
var_dump(fread($h, 100));
fclose($h);

// a "|" list runs left to right, and a filter name is url-decoded
var_dump(file_get_contents('php://filter/read=string.toupper|string.rot13/resource=data:,hello'));
var_dump(file_get_contents('php://filter/string.toupper/resource=data:,a%20b'));

// the context reaches the resource wrapper
class Ctx
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        var_dump(stream_context_get_options($this->context)['ctx']['k']);
        return true;
    }

    public function stream_read($n): string
    {
        return '';
    }

    public function stream_eof(): bool
    {
        return true;
    }
}

stream_wrapper_register('ctxw', 'Ctx');
$c = stream_context_create(['ctx' => ['k' => 'v']]);
$x = fopen('ctxw://x', 'r', false, $c);
fclose($x);
$x = fopen('php://filter/resource=ctxw://x', 'r', false, $c);
fclose($x);

// a user filter attached through the URL gets the stream in $this->stream
class Up extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        echo get_resource_type($this->stream), "\n";
        while ($b = stream_bucket_make_writeable($in)) {
            $consumed += $b->datalen;
            $b->data = strtoupper($b->data);
            stream_bucket_append($out, $b);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('upf', 'Up');
$u = fopen('php://filter/upf/resource=data:,yo', 'r');
var_dump(fread($u, 10));
fclose($u);

try {
    fopen('php://filter/string.toupper', 'r');
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#,
        r#"string(5) "HELLO"
string(3) "PHP"
string(7) "RFC2397"
string(1) "r"
string(48) "php://filter/string.toupper/resource=data:,hello"
int(3)
string(3) "nop"
string(3) "ABC"
string(5) "URYYB"
string(3) "A B"
string(1) "v"
string(1) "v"

Warning: fopen(): Unable to locate filter "resource=ctxw:" in /case.php on line 54

Warning: fopen(): Unable to create filter (resource=ctxw:) in /case.php on line 54

Warning: fopen(): Unable to locate filter "x" in /case.php on line 54

Warning: fopen(): Unable to create filter (x) in /case.php on line 54
stream
string(2) "YO"
Error: No URL resource specified
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn temp_inner_resource() {
    super::assert_php(
        r#"<?php
// php_stream_temp_create_ex encloses a memory stream that registers a
// resource id of its own (memory.c:567), so php://temp and data:// consume
// two ids while php://memory consumes one (bug44818, gh19705).
foreach ([['php://memory', 'r'], ['php://temp', 'r'], ['data://text/plain,hi', 'r']] as [$url, $mode]) {
    $f = fopen($url, $mode);
    echo $url, ' ', (int) $f, "\n";
}
$f = fopen('data://text/plain,hi', 'r');
echo 'filter ', (int) stream_filter_append($f, 'string.toupper', STREAM_FILTER_READ), "\n";
echo 'memory ', (int) fopen('php://memory', 'w'), "\n";
"#,
        b"php://memory 5\nphp://temp 6\ndata://text/plain,hi 8\nfilter 12\nmemory 13\n",
        0,
    );
}

#[test]
fn user_chunk_write() {
    super::assert_php(
        r#"<?php
// A user-space stream writes one chunk_size piece at a time (streams.c:1204),
// and set_file_buffer() forwards WRITE_BUFFER to the wrapper.
class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_write($data): int
    {
        echo "write ", strlen($data), "\n";
        return strlen($data);
    }

    public function stream_set_option($option, $arg1, $arg2): bool
    {
        echo "option $option $arg1 $arg2\n";
        return false;
    }
}

stream_wrapper_register('ww', 'W');
$f = fopen('ww://x', 'r');
var_dump(set_file_buffer($f, 50));
var_dump(stream_set_chunk_size($f, 4));
var_dump(fwrite($f, "abcdefghij"));
"#,
        b"option 3 2 50\nint(-1)\nint(8192)\nwrite 4\nwrite 4\nwrite 2\nint(10)\n",
        0,
    );
}

#[test]
fn user_filter() {
    super::assert_php(
        r#"<?php
// A userland php_user_filter: the filter() callback sees the bucket brigade,
// $this->stream and the closing flag, and onClose runs when the filter goes
// away (user_filters.c:196, :107).
class Up extends php_user_filter
{
    public function onCreate(): bool
    {
        echo "onCreate {$this->filtername} ", var_export($this->params, true), "\n";
        return true;
    }

    public function filter($in, $out, &$consumed, $closing): int
    {
        $n = 0;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $n += $bucket->datalen;
            $consumed += $bucket->datalen;
            $bucket->data = strtoupper($bucket->data);
            stream_bucket_append($out, $bucket);
        }
        echo "filter in=$n closing=", var_export($closing, true),
            " eof=", var_export(feof($this->stream), true), "\n";
        return PSFS_PASS_ON;
    }

    public function onClose(): void
    {
        echo "onClose\n";
    }
}

// a filter whose onCreate() returns false is never attached
class Off extends php_user_filter
{
    public function onCreate(): bool
    {
        return false;
    }
}

stream_filter_register('up', 'Up');
stream_filter_register('off', 'Off');

$h = fopen('php://temp', 'w+');
fwrite($h, "hello world");
rewind($h);
var_dump(stream_filter_append($h, 'up', STREAM_FILTER_READ, ['x' => 1]) !== false);
var_dump(fread($h, 5));
var_dump(fread($h, 100));
fclose($h);

// removing a filter runs onClose and stops it from filtering later reads
$h = fopen('php://temp', 'w+');
fwrite($h, "abcdef");
rewind($h);
$f = stream_filter_append($h, 'up', STREAM_FILTER_READ);
var_dump(fread($h, 2));
var_dump(stream_filter_remove($f));
var_dump(fread($h, 100));
fclose($h);

// FEED_ME keeps the data until the filter passes something on
class Lines extends php_user_filter
{
    private string $buf = '';

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $this->buf .= $bucket->data;
            $consumed += $bucket->datalen;
        }
        $ret = PSFS_FEED_ME;
        while (($p = strpos($this->buf, "\n")) !== false) {
            $line = substr($this->buf, 0, $p);
            $this->buf = substr($this->buf, $p + 1);
            stream_bucket_append($out, stream_bucket_new($this->stream, strrev($line) . "\n"));
            $ret = PSFS_PASS_ON;
        }
        if ($closing && $this->buf !== '') {
            stream_bucket_append($out, stream_bucket_new($this->stream, strrev($this->buf)));
            $this->buf = '';
            $ret = PSFS_PASS_ON;
        }
        return $ret;
    }
}

stream_filter_register('lines', 'Lines');
$h = fopen('php://temp', 'w+');
fwrite($h, "one\ntwo\nthree");
rewind($h);
stream_filter_append($h, 'lines', STREAM_FILTER_READ);
echo stream_get_contents($h);
fclose($h);

// an onCreate() that returns false means append() fails
$h = fopen('php://temp', 'w+');
var_dump(stream_filter_append($h, 'off'));
fclose($h);

// the base class bodies
$base = new php_user_filter();
var_dump($base->onCreate());
try {
    $base->filter(null, null, $consumed, false);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"onCreate up array (
  'x' => 1,
)
bool(true)
filter in=11 closing=true eof=true
string(5) "HELLO"
string(6) " WORLD"
onClose
onCreate up NULL
filter in=6 closing=true eof=true
string(2) "AB"
filter in=0 closing=true eof=false
onClose
bool(true)
string(4) "CDEF"
eno
owt
eerht
Warning: stream_filter_append(): Unable to create or locate filter "off" in /case.php on line 100
bool(false)
bool(true)
php_user_filter::filter(): Argument #1 ($in) must be of type resource, null given
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn user_filter_lifecycle() {
    super::assert_php(
        r#"<?php
// php_user_filter call sequence: the closing flush, `$this->stream`
// (user_filters.c:126) and onClose() at both fclose and shutdown
// (streams.c:469, list.c:66).
class probe extends php_user_filter
{
    public function onCreate(): bool
    {
        echo "onCreate\n";
        return true;
    }

    public function filter($in, $out, &$consumed, bool $closing): int
    {
        $n = 0;
        while ($b = stream_bucket_make_writeable($in)) {
            printf("filter closing=%s data=%s stream=%s\n", var_export($closing, true),
                var_export($b->data, true), get_debug_type($this->stream));
            $consumed += $b->datalen;
            stream_bucket_append($out, $b);
            $n++;
        }
        if (!$n) {
            printf("filter closing=%s empty stream=%s\n", var_export($closing, true),
                get_debug_type($this->stream));
        }
        return PSFS_PASS_ON;
    }

    public function onClose(): void
    {
        printf("onClose stream=%s\n", get_debug_type($this->stream));
    }
}
stream_filter_register('probe', 'probe');

$s = fopen('php://memory', 'r+');
stream_filter_append($s, 'probe');
fwrite($s, 'data');
rewind($s);
echo fread($s, 100), "\n";
// fclose flushes the write chain while the stream is still usable
fclose($s);

// the resource-list destructor frees the rest at shutdown, detached
$t = fopen('php://memory', 'r+');
stream_filter_append($t, 'probe');
fwrite($t, 'tail');
echo "end\n";
"#,
        r#"onCreate
onCreate
filter closing=false data='data' stream=resource (stream)
filter closing=false empty stream=resource (stream)
filter closing=false data='data' stream=resource (stream)
filter closing=true empty stream=resource (stream)
data
filter closing=true empty stream=resource (stream)
onClose stream=null
onClose stream=null
onCreate
onCreate
filter closing=false data='tail' stream=resource (stream)
end
filter closing=true empty stream=null
onClose stream=null
onClose stream=null
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn user_stream_stat() {
    super::assert_php(
        r#"<?php
// fstat() on a user wrapper goes through stream_stat (userspace.c:835): the
// array fills a zeroed statbuf, and a missing/absent array fails the stat.
class Full
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_stat(): array
    {
        return ['size' => 42, 'mode' => 0100644, 'atime' => $this->undefined];
    }
}

stream_wrapper_register('full', 'Full');
var_dump(fstat(fopen('full://x', 'r')));

class None
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }
}

stream_wrapper_register('none', 'None');
var_dump(fstat(fopen('none://x', 'r')));
"#,
        r#"
Warning: Undefined property: Full::$undefined in /case.php on line 15
array(26) {
  [0]=>
  int(0)
  [1]=>
  int(0)
  [2]=>
  int(33188)
  [3]=>
  int(0)
  [4]=>
  int(0)
  [5]=>
  int(0)
  [6]=>
  int(0)
  [7]=>
  int(42)
  [8]=>
  int(0)
  [9]=>
  int(0)
  [10]=>
  int(0)
  [11]=>
  int(0)
  [12]=>
  int(0)
  ["dev"]=>
  int(0)
  ["ino"]=>
  int(0)
  ["mode"]=>
  int(33188)
  ["nlink"]=>
  int(0)
  ["uid"]=>
  int(0)
  ["gid"]=>
  int(0)
  ["rdev"]=>
  int(0)
  ["size"]=>
  int(42)
  ["atime"]=>
  int(0)
  ["mtime"]=>
  int(0)
  ["ctime"]=>
  int(0)
  ["blksize"]=>
  int(0)
  ["blocks"]=>
  int(0)
}

Warning: fstat(): None::stream_stat is not implemented! in /case.php on line 33
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn user_wrapper_callbacks() {
    let buffer_size = crate::platform::STDIO_BUFFER_SIZE;
    super::assert_php(
        r#"<?php
// The wrapper callbacks behind the option-style APIs: stream_set_option
// (userspace.c:996), stream_lock (:872), stream_truncate (:943) and
// stream_metadata (:1225).
class base
{
    public $context;

    public function stream_open($path, $mode, $opened, &$opened_path)
    {
        return true;
    }

    public function stream_eof()
    {
        return false;
    }
}

class full extends base
{
    public function stream_set_option($option, $value, $ptrparam)
    {
        echo "set_option $option ", var_export($value, true), " ", var_export($ptrparam, true), "\n";
        return $this->ret ?? true;
    }

    public function stream_lock($mode)
    {
        echo "lock $mode\n";
        return true;
    }

    public function stream_truncate($size)
    {
        echo "truncate $size\n";
        return true;
    }

    public function stream_metadata($path, $option, $value)
    {
        echo "metadata ", str_replace('full://', '', $path), " $option ",
            is_array($value) ? implode(',', $value) : $value, "\n";
        return false;
    }
}

var_dump(stream_wrapper_register('full', 'full'));
var_dump(stream_wrapper_register('base', 'base'));

$fd = fopen('full://foo', 'r');
$plain = fopen('base://foo', 'r');

var_dump(stream_set_blocking($fd, false));
var_dump(stream_set_timeout($fd, 1, 500000));
var_dump(stream_set_write_buffer($fd, 0));
var_dump(stream_set_write_buffer($fd, 4096));
var_dump(stream_set_read_buffer($fd, 0));
$d = stream_get_meta_data($fd);
$d['wrapper_data']->ret = false;
var_dump(stream_set_blocking($fd, true));
var_dump(stream_set_blocking($plain, true));

var_dump(flock($fd, LOCK_EX | LOCK_NB));
var_dump(flock($fd, LOCK_UN));
var_dump(flock($plain, LOCK_SH));

var_dump(ftruncate($fd, 10));
var_dump(ftruncate($plain, 10));

touch('full://t');
chown('full://t', 'nobody');
chown('full://t', 42);
chgrp('full://t', 'staff');
chgrp('full://t', 42);
chmod('full://t', 0755);
"#,
        format!("bool(true)\nbool(true)\nset_option 1 0 NULL\nbool(true)\nset_option 4 1 500000\nbool(true)\nset_option 3 0 {buffer_size}\nint(0)\nset_option 3 2 4096\nint(0)\nset_option 2 0 {buffer_size}\nint(0)\n\nDeprecated: Creation of dynamic property full::$ret is deprecated in /case.php on line 60\nset_option 1 1 NULL\nbool(false)\n\nWarning: stream_set_blocking(): base::stream_set_option is not implemented! in /case.php on line 62\nbool(false)\nlock 6\nbool(true)\nlock 3\nbool(true)\n\nWarning: flock(): base::stream_lock is not implemented! in /case.php on line 66\nbool(false)\ntruncate 10\nbool(true)\n\nWarning: ftruncate(): Can't truncate this stream! in /case.php on line 69\nbool(false)\nmetadata t 1 \nmetadata t 2 nobody\nmetadata t 3 42\nmetadata t 4 staff\nmetadata t 5 42\nmetadata t 6 493\n").as_bytes(),
        0,
    );
}

#[test]
fn user_wrapper_cast() {
    super::assert_php(
        r#"<?php
// php_userstreamop_cast (userspace.c:1397): the warnings for a missing
// stream_cast, a non-stream return, returning itself, and a returned user
// stream whose own cast is missing (cast.c:316 reports that one too).
class base
{
    public $context;
    public $rv;

    public function stream_open($path, $mode, $opened, &$opened_path)
    {
        return true;
    }

    public function stream_eof()
    {
        return false;
    }
}

class casting extends base
{
    public function stream_cast($castas)
    {
        return $this->rv;
    }
}

stream_wrapper_register('casting', 'casting');
stream_wrapper_register('base', 'base');

$fd = fopen('casting://x', 'r');
$plain = fopen('base://x', 'r');

function try_select($fd, $rv)
{
    $d = stream_get_meta_data($fd);
    $d['wrapper_data']->rv = $rv;
    $r = [$fd];
    $w = $e = null;
    try {
        var_dump(stream_select($r, $w, $e, 0));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

try_select($fd, false);
try_select($fd, 'foo');
try_select($fd, $fd);
try_select($fd, $plain);
try_select($plain, null);
"#,
        r#"
Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42
No stream arrays were passed

Warning: stream_select(): casting::stream_cast must return a stream resource in /case.php on line 42

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42
No stream arrays were passed

Warning: stream_select(): casting::stream_cast must not return itself in /case.php on line 42

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42
No stream arrays were passed

Warning: stream_select(): base::stream_cast is not implemented! in /case.php on line 42

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42
No stream arrays were passed

Warning: stream_select(): base::stream_cast is not implemented! in /case.php on line 42

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in /case.php on line 42
No stream arrays were passed
"#.as_bytes(),
        0,
    );
}

#[test]
fn user_wrapper_mode() {
    super::assert_php(
        r#"<?php
// userspace.c:255: a wrapper registered to a trait, interface or abstract
// class leaves the object undefined (no exception), so fopen() reports
// "operation failed". And fopen never rejects the mode string for a URL
// wrapper; only the plain-files wrapper parses it (plain_wrapper.c:1160).
trait T
{
    public function s()
    {
    }
}
var_dump(stream_wrapper_register('e0ploit', 'T'));
var_dump(@fopen('e0ploit://', 0));

class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        echo "open ", var_export($m, true), "\n";
        return true;
    }
}
stream_wrapper_register('ww', 'W');
foreach (['0', '', 'zz'] as $m) {
    var_dump((bool) @fopen('ww://x', $m));
}
var_dump(@fopen('/nonexistent/x', '0'));
"#,
        b"bool(true)\nbool(false)\nopen '0'\nbool(true)\nopen ''\nbool(true)\nopen 'zz'\nbool(true)\nbool(false)\n",
        0,
    );
}

#[test]
fn user_wrapper_rename_stat() {
    super::assert_php(
        r#"<?php
// rename() refuses a cross-wrapper move (file.c:1223) and php_stat consults
// its cache before calling the wrapper's url_stat again (filestat.c:1274).
class test
{
    public $context;

    public function rename($from, $to)
    {
        echo "rename $from -> $to\n";
        return true;
    }

    public function url_stat($path, $options)
    {
        echo "url_stat $path\n";
        return ['size' => 31337, 'mode' => 0644];
    }
}
stream_wrapper_register('test', 'test');

var_dump(rename('test://a', 'test://b'));
var_dump(@rename('test://a', 'http://b'));
var_dump(rename('test://a', 'file:///tmp/php-rs-no-such-file'));
var_dump(stat('test://c')['size'], filesize('test://c'), filemtime('test://c'));
clearstatcache();
var_dump(filesize('test://c'));
"#,
        r#"rename test://a -> test://b
bool(true)
bool(false)

Warning: rename(): Cannot rename a file across wrapper types in /case.php on line 24
bool(false)
url_stat test://c
int(31337)
int(31337)
int(0)
url_stat test://c
int(31337)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn user_zero_write() {
    super::assert_php(
        r#"<?php
// streams.c:1213: a user-space stream's write op that returns 0 stops the
// chunk loop instead of spinning on the same bytes (gh14506).
class Zero
{
    public $context;
    private $n = 0;

    function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    function stream_write(string $data): int
    {
        echo "write ", strlen($data), "\n";
        return $this->n++ == 0 ? 2 : 0;
    }
}
stream_register_wrapper('zero', Zero::class);
$f = fopen('zero://x', 'w');
var_dump(fwrite($f, 'abcdef'));
var_dump(fwrite($f, 'xyz'));
"#,
        b"write 6\nwrite 4\nint(2)\nwrite 3\nint(0)\n",
        0,
    );
}

#[test]
fn wrapper_scheme_case() {
    super::assert_php(
        r#"<?php
// php_stream_locate_url_wrapper looks a scheme up verbatim, then lowercased
// (streams.c:2035): a mixed-case registration is reachable only by its exact
// case, and unregister is case-sensitive too.
class V
{
    public $context;
    public function stream_open($p, $m, $o, &$op) { return true; }
    public function url_stat($p, $f) { return []; }
}
var_dump(stream_wrapper_register("SPLtest", "V"));
var_dump(file_exists("SPLtest://a"));
var_dump(file_exists("spltest://a"));
var_dump(stream_wrapper_unregister("spltest"));
var_dump(stream_wrapper_unregister("SPLtest"));
"#,
        r#"bool(true)
bool(true)

Warning: file_exists(): Unable to find the wrapper "spltest" - did you forget to enable it when you configured PHP? in /case.php on line 13
bool(false)

Warning: stream_wrapper_unregister(): Unable to unregister protocol spltest:// in /case.php on line 14
bool(false)
bool(true)
"#.as_bytes(),
        0,
    );
}
