#[cfg(feature = "ext-curl")]
#[test]
fn basic() {
    super::Case::new("curl/basic.php", r#"<?php
// no network: everything goes through file:// on a file this script creates
$f = sys_get_temp_dir() . "/php-rs-curl-basic.txt";
$fp = fopen($f, "w");
fwrite($fp, "hello\n");
fclose($fp);

var_dump(extension_loaded("curl"));
$v = curl_version();
echo isset($v["version"]), " ", isset($v["ssl_version"]), " ", $v["version_number"] > 0, "\n";

echo curl_strerror(CURLE_URL_MALFORMAT), "\n";
echo curl_strerror(0), "\n";

$c = curl_init("file://$f");
var_dump($c instanceof CurlHandle);
curl_setopt($c, CURLOPT_RETURNTRANSFER, true);
var_export(curl_exec($c));
echo "\n", curl_errno($c), " ", var_export(curl_error($c), true), "\n";

// a missing file: the error buffer text, not curl_easy_strerror
$bad = curl_init("file:///no/such/curl-file");
curl_setopt($bad, CURLOPT_RETURNTRANSFER, true);
var_dump(curl_exec($bad));
echo curl_errno($bad), " ", var_export(curl_error($bad), true), "\n";

// reset drops the URL; the error text depends on the MAXREDIRS default
curl_reset($c);
var_dump(curl_exec($c));
echo curl_errno($c), " ", var_export(curl_error($c), true), "\n";

// curl_setopt_array
curl_setopt_array($c, [CURLOPT_URL => "file://$f", CURLOPT_RETURNTRANSFER => true]);
var_export(curl_exec($c));
echo "\n";

// escape round trip
$esc = curl_escape($c, "a b/c");
echo $esc, " ", curl_unescape($c, $esc), "\n";

// stable getinfo keys only; the time and speed ones change every run
foreach (curl_getinfo($c) as $k => $v) {
    // `url` holds the temp path, which differs between machines
    if ($k === "url" || str_contains($k, "time") || str_contains($k, "speed")) continue;
    echo $k, "=", var_export($v, true), "\n";
}

// a single option: a null libcurl string is false here, unlike the array form
var_export(curl_getinfo($c, CURLINFO_REDIRECT_URL));
echo "\n";
var_export(curl_getinfo($c, CURLINFO_SCHEME));
echo "\n";

// curl_close is a deprecated no-op since 8.0
curl_close($c);
var_export(curl_exec($c));
echo "\n";

// CurlHandle rejects dynamic properties
try {
    $c->x = 1;
    echo "set\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#)
        .check(r#"bool(true)
1 1 1
URL using bad/illegal format or missing URL
No error
bool(true)
'hello
'
0 ''
bool(false)
37 'Could not open file /no/such/curl-file'
bool(false)
3 'No URL set'
'hello
'
a%20b%2Fc a b/c
content_type=NULL
http_code=0
header_size=0
request_size=0
ssl_verify_result=0
redirect_count=0
size_upload=0.0
size_download=6.0
download_content_length=6.0
upload_content_length=-1.0
redirect_url=''
primary_ip=''
certinfo=array (
)
primary_port=-1
local_ip=''
local_port=-1
http_version=0
protocol=1024
ssl_verifyresult=0
scheme='file'
effective_method='GET'
capath=''
cainfo=''
used_proxy=0
httpauth_used=0
proxyauth_used=0
conn_id=1
false
'file'

Deprecated: Function curl_close() is deprecated since 8.5, as it has no effect since PHP 8.0 in Standard input code on line 55
'hello
'
Cannot create dynamic property CurlHandle::$x
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-curl")]
#[test]
fn callback_destructor() {
    super::Case::new(
        "curl/callback_destructor.php",
        r#"<?php
// requires: curl
class CurlCallbackReceiver {
    public function __construct(private CurlHandle $handle) {}

    public function write(CurlHandle $handle, string $data): int {
        curl_setopt($handle, CURLOPT_WRITEFUNCTION, null);
        return strlen($data);
    }

    public function __destruct() {
        try {
            curl_reset($this->handle);
        } catch (Error $error) {
            echo $error->getMessage(), "\n";
        }
        curl_setopt($this->handle, CURLOPT_WRITEFUNCTION, static function ($handle, $data) {
            echo "Replacement callback ran\n";
            return strlen($data);
        });
    }
}

$handle = curl_init('file://' . __FILE__);
curl_setopt($handle, CURLOPT_WRITEFUNCTION, [new CurlCallbackReceiver($handle), 'write']);
var_dump(curl_exec($handle), curl_exec($handle));
"#,
    )
    .with_script()
    .check(
        r#"curl_reset(): Attempt to reset cURL handle from a callback
Replacement callback ran
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-curl")]
#[test]
fn callbacks() {
    super::Case::new(
        "curl/callbacks.php",
        r#"<?php
// no network: file:// on a file this script creates, plus a callback that aborts
$f = sys_get_temp_dir() . "/php-rs-curl-cb.txt";
$fp = fopen($f, "w");
fwrite($fp, "hello world");
fclose($fp);

// a write callback sees the body; a short return aborts the transfer
$seen = "";
$c = curl_init("file://$f");
curl_setopt($c, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) use (&$seen) {
    $seen .= $chunk;
    return strlen($chunk);
});
var_dump(curl_exec($c));
echo $seen, " ", curl_errno($c), "\n";

$bad = curl_init("file://$f");
curl_setopt($bad, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    return 0;
});
var_dump(curl_exec($bad));
echo curl_errno($bad), " ", var_export(curl_error($bad), true), "\n";

// the header callback receives each header line and accepts it
$headers = [];
$h = curl_init("file://$f");
curl_setopt($h, CURLOPT_HEADERFUNCTION, function ($ch, $line) use (&$headers) {
    $headers[] = trim($line);
    return strlen($line);
});
curl_setopt($h, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    return strlen($chunk);
});
var_dump(curl_exec($h));
sort($headers);
foreach ($headers as $line) {
    // Last-Modified carries the file's mtime, which differs per run
    if (str_starts_with($line, "Last-Modified:")) continue;
    echo "hdr: ", $line === "" ? "(empty)" : $line, "\n";
}
// a header callback returning the wrong length aborts before the body
$hb = curl_init("file://$f");
curl_setopt($hb, CURLOPT_HEADERFUNCTION, function ($ch, $line) {
    return 0;
});
curl_setopt($hb, CURLOPT_WRITEFUNCTION, function ($ch, $chunk) {
    echo "body reached\n";
    return strlen($chunk);
});
var_dump(curl_exec($hb));
echo curl_errno($hb), " ", var_export(curl_error($hb), true), "\n";

// CURLOPT_FILE writes the body to a stream
$out = sys_get_temp_dir() . "/php-rs-curl-out.txt";
$of = fopen($out, "w");
$file = curl_init("file://$f");
curl_setopt($file, CURLOPT_FILE, $of);
var_dump(curl_exec($file));
fflush($of);
$rf = fopen($out, "r");
echo fread($rf, 100), "\n";

// a read-only handle is rejected
$ro = fopen($out, "r");
try {
    curl_setopt(curl_init(), CURLOPT_FILE, $ro);
    echo "accepted\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
// and so is something that is not a stream at all
try {
    curl_setopt(curl_init(), CURLOPT_FILE, 1);
    echo "accepted\n";
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// a copy keeps the URL and options and transfers on its own
$copy = curl_copy_handle($c);
var_export(curl_exec($copy));
echo " ", curl_errno($copy), "\n";
curl_setopt($c, CURLOPT_URL, "file:///no/such/curl-copy");
var_dump(curl_exec($copy));
"#,
    )
    .check(
        r#"bool(true)
hello world 0
bool(false)
23 'Failure writing output to destination, passed 11 returned 0'
bool(true)
hdr: (empty)
hdr: Accept-ranges: bytes
hdr: Content-Length: 11
bool(false)
23 'Failure writing output to destination, passed 20 returned 0'
bool(true)
hello world
curl_setopt(): The provided file handle must be writable
curl_setopt(): supplied argument is not a valid File-Handle resource
true 0
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-curl")]
#[test]
fn certinfo() {
    super::Case::new(
        "curl/certinfo.php",
        r#"<?php
$handle = curl_init('https://localhost/');
curl_setopt($handle, CURLOPT_CERTINFO, true);
var_dump(curl_getinfo($handle, CURLINFO_CERTINFO));
var_dump(curl_getinfo($handle)['certinfo']);
"#,
    )
    .check(b"array(0) {\n}\narray(0) {\n}\n", 0);
}

#[cfg(feature = "ext-curl")]
#[test]
fn multi() {
    super::Case::new("curl/multi.php", r#"<?php
$dir = sys_get_temp_dir();
$a = "$dir/php-rs-curl-multi-a.txt";
$b = "$dir/php-rs-curl-multi-b.txt";
foreach ([$a => "alpha\n", $b => "beta\n"] as $path => $body) {
    $fp = fopen($path, "w");
    fwrite($fp, $body);
    fclose($fp);
}

$m = curl_multi_init();
var_dump($m instanceof CurlMultiHandle);

$ha = curl_init("file://$a");
$hb = curl_init("file://$b");
curl_setopt($ha, CURLOPT_RETURNTRANSFER, true);
curl_setopt($hb, CURLOPT_RETURNTRANSFER, true);

echo curl_multi_add_handle($m, $ha), " ", curl_multi_add_handle($m, $hb), "\n";

// adding the same handle twice is an error, and it sticks
$dup = curl_multi_add_handle($m, $ha);
echo $dup, " ", curl_multi_errno($m), " ", curl_multi_strerror($dup), "\n";

$running = null;
do {
    echo curl_multi_exec($m, $running), " ";
} while ($running);
echo "\n";

$queued = null;
$seen = [];
while ($info = curl_multi_info_read($m, $queued)) {
    $seen[] = [$info["msg"], $info["result"], $queued];
}
sort($seen);
var_export($seen);
echo "\n";
// the queue is drained
var_dump(curl_multi_info_read($m));

var_export(curl_multi_getcontent($ha));
echo " ";
var_export(curl_multi_getcontent($hb));
echo "\n";

// the multi result is what curl_errno sees afterwards
echo curl_errno($ha), " ", curl_errno($hb), "\n";

// select on an idle multi returns immediately
echo curl_multi_select($m, 0.0) >= 0 ? "ready\n" : "stuck\n";

echo curl_multi_remove_handle($m, $ha), " ", curl_multi_errno($m), "\n";
// removing a handle that is not in the set
$gone = curl_multi_remove_handle($m, $ha);
echo $gone, " ", curl_multi_strerror($gone), "\n";

curl_multi_close($m);
// getcontent survives the close
var_export(curl_multi_getcontent($hb));
echo "\n";
"#)
        .check(b"bool(true)\n0 0\n7 7 The easy handle is already added to a multi handle\n0 \narray (\n  0 => \n  array (\n    0 => 1,\n    1 => 0,\n    2 => 0,\n  ),\n  1 => \n  array (\n    0 => 1,\n    1 => 0,\n    2 => 1,\n  ),\n)\nbool(false)\n'alpha\n' 'beta\n'\n0 0\nready\n0 0\n0 No error\n'beta\n'\n", 0);
}

#[cfg(feature = "ext-curl")]
#[test]
fn objects() {
    super::Case::new("curl/objects.php", r#"<?php
// no network: file:// uploads through a temp file, share handles, and the
// option-validation paths
$src = sys_get_temp_dir() . "/php-rs-curl-upload-src.txt";
$dst = sys_get_temp_dir() . "/php-rs-curl-upload-dst.txt";
file_put_contents($src, "uploaded body");

// CURLFile: the constructor fills name/mime/postname only when given
$f = new CURLFile($src, "text/plain", "posted.txt");
var_dump($f->getFilename(), $f->getMimeType(), $f->getPostFilename());
$f2 = curl_file_create($src);
var_dump($f2->getFilename(), $f2->getMimeType(), var_export($f2->getPostFilename(), true));
$f2->setMimeType("text/x-test");
$f2->setPostFilename("renamed.txt");
var_dump($f2->getMimeType(), $f2->getPostFilename());

// an upload through CURLOPT_INFILE drives the read callback (its $fp argument)
$in = fopen($src, "r");
$c = curl_init("file://$dst");
curl_setopt($c, CURLOPT_UPLOAD, true);
curl_setopt($c, CURLOPT_INFILE, $in);
$chunks = "";
curl_setopt($c, CURLOPT_READFUNCTION, function ($ch, $fp, $len) use (&$chunks) {
    $data = fread($fp, $len);
    $chunks .= $data;
    return $data;
});
var_dump(curl_exec($c));
echo strlen($chunks) > 0 ? "read something\n" : "read nothing\n";

// copy/clone keep the POSTFIELDS mime and the private data
$p = curl_init();
curl_setopt($p, CURLOPT_PRIVATE, ["k" => "v"]);
var_dump(curl_getinfo($p, CURLINFO_PRIVATE));
$pq = curl_copy_handle($p);
var_dump(curl_getinfo($pq, CURLINFO_PRIVATE));
var_dump((int) $p > 0);
$cl = clone $p;
var_dump(curl_getinfo($cl, CURLINFO_PRIVATE));

// share handles
$sh = curl_share_init();
var_dump($sh instanceof CurlShareHandle);
var_dump(curl_share_setopt($sh, CURLSHOPT_SHARE, CURL_LOCK_DATA_DNS));
var_dump(curl_share_errno($sh), curl_share_strerror(0));
try {
    curl_share_setopt($sh, -1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(curl_share_errno($sh), curl_share_strerror(curl_share_errno($sh)));
var_dump(curl_share_close($sh) === null);
$ps = curl_share_init_persistent([CURL_LOCK_DATA_DNS, CURL_LOCK_DATA_CONNECT]);
var_dump($ps->options);
try {
    curl_share_setopt($ps, CURLSHOPT_SHARE, CURL_LOCK_DATA_DNS);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
foreach ([[], [CURL_LOCK_DATA_COOKIE], [30]] as $opts) {
    try {
        curl_share_init_persistent($opts);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

// direct construction is refused
foreach (["CurlHandle", "CurlMultiHandle", "CurlShareHandle", "CurlSharePersistentHandle"] as $cls) {
    try {
        new $cls();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

// multi handles
$mh = curl_multi_init();
$e1 = curl_init("file://$src");
curl_setopt($e1, CURLOPT_RETURNTRANSFER, true);
var_dump(curl_multi_add_handle($mh, $e1));
var_dump(count(curl_multi_get_handles($mh)));
$running = 0;
do {
    $rc = curl_multi_exec($mh, $running);
} while ($running > 0);
var_dump($rc, $running);
var_dump(strlen(curl_multi_getcontent($e1)));
var_dump(curl_multi_remove_handle($mh, $e1));
var_dump(count(curl_multi_get_handles($mh)));
var_dump(curl_multi_errno($mh), curl_multi_strerror(0));
var_dump(curl_multi_setopt($mh, CURLMOPT_MAXCONNECTS, 10));
try {
    curl_multi_setopt($mh, -1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(curl_multi_errno($mh), curl_multi_strerror(curl_multi_errno($mh)));

// protocol option validation under open_basedir is exercised by the PHPT
// suite; here just the accepted form
$pv = curl_init();
var_dump(curl_setopt($pv, CURLOPT_PROTOCOLS_STR, "http,https"));

// a callback option must be callable
try {
    curl_setopt($pv, CURLOPT_WRITEFUNCTION, "no_such_function");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    curl_setopt_array($pv, [CURLOPT_XFERINFOFUNCTION => "no_such_function"]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// CURLINFO_HEADER_OUT is also a setopt option
var_dump(curl_setopt($pv, CURLINFO_HEADER_OUT, true));

@unlink($dst);
"#)
        .check(r#"string(@LEN27@) "@ROOT@/php-rs-curl-upload-src.txt"
string(10) "text/plain"
string(10) "posted.txt"
string(@LEN27@) "@ROOT@/php-rs-curl-upload-src.txt"
string(0) ""
string(2) "''"
string(11) "text/x-test"
string(11) "renamed.txt"
bool(true)
read something
array(1) {
  ["k"]=>
  string(1) "v"
}
array(1) {
  ["k"]=>
  string(1) "v"
}
bool(true)
array(1) {
  ["k"]=>
  string(1) "v"
}
bool(true)
bool(true)
int(0)
string(8) "No error"
curl_share_setopt(): Argument #2 ($option) is not a valid cURL share option
int(1)
string(20) "Unknown share option"

Deprecated: Function curl_share_close() is deprecated since 8.5, as it has no effect since PHP 8.0 in Standard input code on line 52
bool(true)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(5)
}
curl_share_setopt(): Argument #1 ($share_handle) must be of type CurlShareHandle, CurlSharePersistentHandle given
curl_share_init_persistent(): Argument #1 ($share_options) must not be empty
curl_share_init_persistent(): Argument #1 ($share_options) must not contain CURL_LOCK_DATA_COOKIE because sharing cookies across PHP requests is unsafe
curl_share_init_persistent(): Argument #1 ($share_options) must contain only CURL_LOCK_DATA_* constants
Cannot directly construct CurlHandle, use curl_init() instead
Cannot directly construct CurlMultiHandle, use curl_multi_init() instead
Cannot directly construct CurlShareHandle, use curl_share_init() instead
Cannot directly construct CurlSharePersistentHandle, use curl_share_init_persistent() instead
int(0)
int(1)
int(0)
int(0)
int(13)
int(0)
int(0)
int(0)
string(8) "No error"
bool(true)
curl_multi_setopt(): Argument #2 ($option) is not a valid cURL multi option
int(6)
string(14) "Unknown option"
bool(true)
curl_setopt(): Argument #3 ($value) must be a valid callback for option CURLOPT_WRITEFUNCTION, function "no_such_function" not found or invalid function name
curl_setopt_array(): Argument #2 ($options) must be a valid callback for option CURLOPT_XFERINFOFUNCTION, function "no_such_function" not found or invalid function name
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-curl")]
#[test]
fn stderr_temp() {
    super::Case::new(
        "curl/stderr_temp.php",
        r#"<?php
// requires: curl
$stream = fopen('php://temp', 'w+b');
$handle = curl_init('file://' . __FILE__);
curl_setopt($handle, CURLOPT_RETURNTRANSFER, true);
curl_setopt($handle, CURLOPT_VERBOSE, true);
var_dump(curl_setopt($handle, CURLOPT_STDERR, $stream));
$copy = curl_copy_handle($handle);
curl_setopt($handle, CURLOPT_STDERR, null);
unset($handle);
var_dump(curl_exec($copy) === file_get_contents(__FILE__));
rewind($stream);
var_dump(stream_get_contents($stream) !== '');
"#,
    )
    .with_script()
    .check(b"bool(true)\nbool(true)\nbool(true)\n", 0);
}
