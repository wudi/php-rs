#[test]
fn exceptions() {
    super::assert_php(
        r#"<?php
// Uri exception classes, UrlValidationError, and the readonly-object rules
$err = new Uri\WhatWg\UrlValidationError("ctx", Uri\WhatWg\UrlValidationErrorType::HostMissing, true);
var_dump($err);
echo $err->context, ' ', $err->type->name, ' ', var_export($err->failure, true), "\n";

foreach ([
    fn() => $err->__construct("again", Uri\WhatWg\UrlValidationErrorType::PortInvalid, false),
    fn() => $err->context = "x",
    function () use ($err) {
        $err->failure = false;
    },
] as $fn) {
    try {
        $fn();
        echo "no error\n";
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
var_dump($err->context);

$prev = new Exception("prev");
$ex = new Uri\WhatWg\InvalidUrlException("message", [$err], 42, $prev);
echo $ex->getMessage(), ' ', $ex->getCode(), ' ', $ex->getPrevious()?->getMessage(), "\n";
var_dump($ex->errors);
var_dump($ex instanceof Uri\InvalidUriException, $ex instanceof Uri\UriException, $ex instanceof Exception);
try {
    new Uri\WhatWg\InvalidUrlException("m", [new stdClass]);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    new Uri\WhatWg\InvalidUrlException("m", [$err => 1]);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
$ex2 = new Uri\WhatWg\InvalidUrlException();
var_dump($ex2->getMessage(), $ex2->errors, $ex2->getPrevious());
try {
    $ex->__construct("second");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
echo $ex->getMessage(), "\n";

// readonly URI objects reject a second construction and direct property writes
$u = Uri\Rfc3986\Uri::parse("https://a/");
try {
    $u->__construct("https://b/");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    $u->path = "/x";
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
var_dump($u->toString());

// enum cases and error hierarchy
var_dump(Uri\UriComparisonMode::cases());
var_dump(Uri\UriComparisonMode::ExcludeFragment instanceof UnitEnum, Uri\UriComparisonMode::IncludeFragment->name);
var_dump(defined('Uri\UriComparisonMode::Nope'));
$err2 = new Uri\UriError("e");
var_dump($err2 instanceof Error);
var_dump((new ReflectionClass(Uri\Rfc3986\Uri::class))->isFinal(), (new ReflectionClass(Uri\WhatWg\Url::class))->isReadOnly());
"#,
        r#"object(Uri\WhatWg\UrlValidationError)#1 (3) {
  ["context"]=>
  string(3) "ctx"
  ["type"]=>
  enum(Uri\WhatWg\UrlValidationErrorType::HostMissing)
  ["failure"]=>
  bool(true)
}
ctx HostMissing true
Error: Cannot modify readonly property Uri\WhatWg\UrlValidationError::$context
Error: Cannot modify readonly property Uri\WhatWg\UrlValidationError::$context
Error: Cannot modify readonly property Uri\WhatWg\UrlValidationError::$failure
string(3) "ctx"
message 42 prev
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#1 (3) {
    ["context"]=>
    string(3) "ctx"
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::HostMissing)
    ["failure"]=>
    bool(true)
  }
}
bool(true)
bool(true)
bool(true)
ValueError: Uri\WhatWg\InvalidUrlException::__construct(): Argument #2 ($errors) must be a list of Uri\WhatWg\UrlValidationError
TypeError: Cannot access offset of type Uri\WhatWg\UrlValidationError on array
string(0) ""
array(0) {
}
NULL
Error: Cannot modify readonly property Uri\WhatWg\InvalidUrlException::$errors
second
Error: Cannot modify readonly object of class Uri\Rfc3986\Uri
Error: Cannot create dynamic property Uri\Rfc3986\Uri::$path
string(10) "https://a/"
array(2) {
  [0]=>
  enum(Uri\UriComparisonMode::IncludeFragment)
  [1]=>
  enum(Uri\UriComparisonMode::ExcludeFragment)
}
bool(true)
string(15) "IncludeFragment"
bool(false)
bool(true)
bool(true)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn extension() {
    super::assert_php(
        r#"<?php
// ext/uri registers no functions; check extension introspection and that
// unrelated operator/compare paths are untouched
var_dump(extension_loaded('uri'), phpversion('uri'));
var_dump(get_extension_funcs('uri'));
var_dump(in_array('uri', get_loaded_extensions(), true));
var_dump(class_exists('Uri\Rfc3986\Uri'), interface_exists('Uri\UriException'));
var_dump(function_exists('uri_parse'));

$a = [1, 2];
$b = [3];
var_dump($a + $b, $a == $b, $a <=> $b);
$x = new ArrayObject([1]);
$y = new ArrayObject([1]);
var_dump($x == $y, $x <=> $y, (clone $x) == $x);
"#,
        r#"bool(true)
string(10) "8.5.14-dev"
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
bool(false)
int(1)
bool(true)
int(0)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ipv4_error_context() {
    super::assert_php(
        r#"<?php
// Validation errors in IPv4 parts end at the host boundary.
foreach (['1.2.3.4.5:99/path', '1.2.3.4.5.6?x', '1.2.3.999/abc', '1..4/a', '1.2.3.4.5#x'] as $authority) {
    $errors = [];
    var_dump(Uri\WhatWg\Url::parse('https://' . $authority, null, $errors));
    foreach ($errors as $error) {
        var_dump($error->context);
    }
}
"#,
        b"NULL\nstring(1) \"5\"\nNULL\nstring(3) \"5.6\"\nNULL\nstring(3) \"999\"\nNULL\nstring(2) \".4\"\nNULL\nstring(1) \"5\"\n",
        0,
    );
}

#[test]
fn rfc3986_compatibility() {
    super::assert_php(
        r#"<?php
use Uri\Rfc3986\Uri;

$uri = new Uri('HTTP://[::ffff:192.0.2.1]:0000000000000000000080/a/%2e%2e/b?%7e#');
var_dump($uri->getRawHost(), $uri->getHost(), $uri->getPort());
var_dump($uri->toRawString(), $uri->toString());
var_dump((new Uri('foo:a/b#old'))->resolve('%2e%2e/x')->toRawString());
var_dump((new Uri('/'))->withHost('example.test')->toRawString());
var_dump((new Uri('./first:segment'))->withHost('example.test')->getPath());
var_dump((new Uri('a/../..'))->withHost('example.test')->getPath());
"#,
        r#"string(18) "[::ffff:192.0.2.1]"
string(18) "[::ffff:192.0.2.1]"
int(80)
string(87) "HTTP://[0000:0000:0000:0000:0000:ffff:c000:0201]:0000000000000000000080/a/%2e%2e/b?%7e#"
string(56) "http://[0000:0000:0000:0000:0000:ffff:c000:0201]:80/b?~#"
string(14) "foo:a/%2e%2e/x"
string(14) "//example.test"
string(16) "/./first:segment"
string(3) "/.."
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rfc3986_object() {
    super::assert_php(
        r#"<?php
// Uri\Rfc3986\Uri: equals(), clone, (un)serialize(), __debugInfo(), string forms
$a = Uri\Rfc3986\Uri::parse("https://example.com/a#f1");
$b = Uri\Rfc3986\Uri::parse("https://example.com/a#f2");
$c = Uri\Rfc3986\Uri::parse("https://example.com/b#f1");
$w = Uri\WhatWg\Url::parse("https://example.com/a#f1");

var_dump($a->equals($b));
var_dump($a->equals($b, Uri\UriComparisonMode::ExcludeFragment));
var_dump($a->equals($b, Uri\UriComparisonMode::IncludeFragment));
var_dump($a->equals($c));
var_dump($a->equals($a, Uri\UriComparisonMode::IncludeFragment));

try {
    var_dump($a->equals($w));
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

$d = clone $a;
var_dump($d->equals($a, Uri\UriComparisonMode::IncludeFragment));
var_dump($d->withFragment("f3")->toString(), $a->toString());

var_dump($a->toString(), $a->toRawString());
var_dump(Uri\Rfc3986\Uri::parse("https://xn--go8h.com/%F0%9F%90%98")->toRawString());

$ser = serialize($a);
var_dump($ser);
$back = unserialize($ser);
var_dump($back->equals($a, Uri\UriComparisonMode::IncludeFragment), $back->toString());

foreach ([
    'O:15:"Uri\Rfc3986\Uri":0:{}',
    'O:15:"Uri\Rfc3986\Uri":1:{i:0;s:1:"x";}',
    'O:15:"Uri\Rfc3986\Uri":1:{s:3:"uri";a:0:{}}',
    'O:15:"Uri\Rfc3986\Uri":1:{s:3:"uri";s:10:"https://a/";}',
    'O:15:"Uri\Rfc3986\Uri":2:{s:3:"uri";s:10:"https://a/";s:1:"x";N;}',
    'O:15:"Uri\Rfc3986\Uri":1:{s:3:"uri";s:4:"a b";}',
] as $payload) {
    try {
        var_dump(unserialize($payload));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}

// __debugInfo(): one key per non-null component, in the C table's order
var_dump(Uri\Rfc3986\Uri::parse("https://u:p@h:1/p?q#f"));
var_dump(Uri\Rfc3986\Uri::parse("mailto:x@y"));
"#,
        r#"bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
TypeError: Uri\Rfc3986\Uri::equals(): Argument #1 ($uri) must be of type Uri\Rfc3986\Uri, Uri\WhatWg\Url given
bool(true)
string(24) "https://example.com/a#f3"
string(24) "https://example.com/a#f1"
string(24) "https://example.com/a#f1"
string(24) "https://example.com/a#f1"
string(33) "https://xn--go8h.com/%F0%9F%90%98"
string(89) "O:15:"Uri\Rfc3986\Uri":2:{i:0;a:1:{s:3:"uri";s:24:"https://example.com/a#f1";}i:1;a:0:{}}"
bool(true)
string(24) "https://example.com/a#f1"
Exception: Invalid serialization data for Uri\Rfc3986\Uri object
Exception: Invalid serialization data for Uri\Rfc3986\Uri object
Exception: Invalid serialization data for Uri\Rfc3986\Uri object
Exception: Invalid serialization data for Uri\Rfc3986\Uri object
Exception: Invalid serialization data for Uri\Rfc3986\Uri object

Warning: unserialize(): Error at offset 45 of 47 bytes in /case.php on line 41
bool(false)
object(Uri\Rfc3986\Uri)#11 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  string(1) "u"
  ["password"]=>
  string(1) "p"
  ["host"]=>
  string(1) "h"
  ["port"]=>
  int(1)
  ["path"]=>
  string(2) "/p"
  ["query"]=>
  string(1) "q"
  ["fragment"]=>
  string(1) "f"
}
object(Uri\Rfc3986\Uri)#11 (8) {
  ["scheme"]=>
  string(6) "mailto"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  NULL
  ["port"]=>
  NULL
  ["path"]=>
  string(3) "x@y"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn rfc3986_read() {
    super::assert_php(
        r##"<?php
// Uri\Rfc3986\Uri::parse + every reader (Raw / Ascii / Unicode modes)
$uri = Uri\Rfc3986\Uri::parse("HTTPS://user:p%40ss@Example.COM:8080/a/b%20c/?q=1&r=%C3%A9#fr%20ag");
var_dump($uri);

$getters = [
    'getScheme', 'getRawScheme', 'getUserInfo', 'getRawUserInfo', 'getUsername', 'getRawUsername',
    'getPassword', 'getRawPassword', 'getHost', 'getRawHost', 'getPort', 'getPath', 'getRawPath',
    'getQuery', 'getRawQuery', 'getFragment', 'getRawFragment',
];
foreach ($getters as $g) {
    echo $g, ': ';
    var_dump($uri->$g());
}

// absent components are null, present-but-empty ones are ""
$empty = Uri\Rfc3986\Uri::parse("https://example.com/?");
foreach (['getScheme', 'getUsername', 'getHost', 'getPort', 'getQuery', 'getFragment', 'getPath'] as $g) {
    echo $g, ': ';
    var_dump($empty->$g());
}

// relative references and odd hosts
foreach ([
    "/rel/../path",
    "//host/x",
    "mailto:user@example.com",
    "https://[::1]/ip6",
    "https://[v1.fe80]/ipfuture",
    "https://example.com:0/",
    "?q",
    "#frag",
    "",
] as $s) {
    $u = Uri\Rfc3986\Uri::parse($s);
    echo "--- ", var_export($s, true), "\n";
    var_dump($u?->toString(), $u?->getHost(), $u?->getPort(), $u?->getPath(), $u?->getQuery(), $u?->getFragment());
}

// failure modes
foreach (["http://host:99999999999999999999999/", "http://host:65536/", "a b", "%zz"] as $bad) {
    try {
        var_dump(Uri\Rfc3986\Uri::parse($bad));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
"##,
        r##"object(Uri\Rfc3986\Uri)#1 (8) {
  ["scheme"]=>
  string(5) "HTTPS"
  ["username"]=>
  string(4) "user"
  ["password"]=>
  string(6) "p%40ss"
  ["host"]=>
  string(11) "Example.COM"
  ["port"]=>
  int(8080)
  ["path"]=>
  string(9) "/a/b%20c/"
  ["query"]=>
  string(12) "q=1&r=%C3%A9"
  ["fragment"]=>
  string(7) "fr%20ag"
}
getScheme: string(5) "https"
getRawScheme: string(5) "HTTPS"
getUserInfo: string(11) "user:p%40ss"
getRawUserInfo: string(11) "user:p%40ss"
getUsername: string(4) "user"
getRawUsername: string(4) "user"
getPassword: string(6) "p%40ss"
getRawPassword: string(6) "p%40ss"
getHost: string(11) "example.com"
getRawHost: string(11) "Example.COM"
getPort: int(8080)
getPath: string(9) "/a/b%20c/"
getRawPath: string(9) "/a/b%20c/"
getQuery: string(12) "q=1&r=%C3%A9"
getRawQuery: string(12) "q=1&r=%C3%A9"
getFragment: string(7) "fr%20ag"
getRawFragment: string(7) "fr%20ag"
getScheme: string(5) "https"
getUsername: NULL
getHost: string(11) "example.com"
getPort: NULL
getQuery: string(0) ""
getFragment: NULL
getPath: string(1) "/"
--- '/rel/../path'
string(5) "/path"
NULL
NULL
string(5) "/path"
NULL
NULL
--- '//host/x'
string(8) "//host/x"
string(4) "host"
NULL
string(2) "/x"
NULL
NULL
--- 'mailto:user@example.com'
string(23) "mailto:user@example.com"
NULL
NULL
string(16) "user@example.com"
NULL
NULL
--- 'https://[::1]/ip6'
string(53) "https://[0000:0000:0000:0000:0000:0000:0000:0001]/ip6"
string(5) "[::1]"
NULL
string(4) "/ip6"
NULL
NULL
--- 'https://[v1.fe80]/ipfuture'
string(26) "https://[v1.fe80]/ipfuture"
string(9) "[v1.fe80]"
NULL
string(9) "/ipfuture"
NULL
NULL
--- 'https://example.com:0/'
string(22) "https://example.com:0/"
string(11) "example.com"
int(0)
string(1) "/"
NULL
NULL
--- '?q'
string(2) "?q"
NULL
NULL
string(0) ""
string(1) "q"
NULL
--- '#frag'
string(5) "#frag"
NULL
NULL
string(0) ""
NULL
string(4) "frag"
--- ''
string(0) ""
NULL
NULL
string(0) ""
NULL
NULL
NULL
object(Uri\Rfc3986\Uri)#4 (8) {
  ["scheme"]=>
  string(4) "http"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(4) "host"
  ["port"]=>
  int(65536)
  ["path"]=>
  string(1) "/"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
NULL
NULL
"##
        .as_bytes(),
        0,
    );
}

#[test]
fn rfc3986_write() {
    super::assert_php(
        r##"<?php
// Uri\Rfc3986\Uri writers: with*(), immutability, write errors, resolve()
$u = Uri\Rfc3986\Uri::parse("https://user:pw@example.com/a?q#f");
var_dump($u->toString());
$v = $u->withScheme("http")
    ->withUserInfo("x:y")
    ->withHost("other.test")
    ->withPort(8080)
    ->withPath("/p/q")
    ->withQuery("n=1")
    ->withFragment(null);
var_dump($v->toString(), $v->getPort(), $v->getUserInfo(), $v->getUsername(), $v->getPassword());
var_dump($u->toString());
var_dump($v->withPort(null)->toString(), $v->withQuery(null)->toString());
var_dump($v->withUserInfo(null)->getUsername(), $v->withUserInfo("solo")->getPassword());

// malformed components keep the old value and throw
foreach ([
    ['withScheme', '1http'],
    ['withScheme', 'ht tp'],
    ['withHost', 'exa mple.com'],
    ['withHost', ''],
    ['withPort', -1],
    ['withPort', 65536],
    ['withPath', "a\x00b"],
    ['withQuery', "x y"],
    ['withFragment', "\xff"],
] as [$m, $arg]) {
    try {
        $r = $v->$m($arg);
        echo "$m: ", var_dump($r), "\n";
    } catch (Throwable $e) {
        echo "$m: ", $e::class, ': ', $e->getMessage(), "\n";
    }
}
var_dump($v->toString());
var_dump($v->withPath('')->toString(), $v->withPath('/')->toString());

// resolve()
$base = Uri\Rfc3986\Uri::parse("https://example.com/dir/file?a#f");
foreach (["sub/x", "/abs", "//h/p", "?q2", "#f2", "", "../up/./x", "g;x?y#z"] as $rel) {
    echo var_export($rel, true), " => ";
    var_dump($base->resolve($rel)->toString());
}
try {
    Uri\Rfc3986\Uri::parse("/rel")->resolve("x");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    $bad = Uri\Rfc3986\Uri::parse("https://a/");
    $bad->resolve("http://h:99999999999999999999999999/");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
"##,
        r#"string(33) "https://user:pw@example.com/a?q#f"
string(34) "http://x:y@other.test:8080/p/q?n=1"
int(8080)
string(3) "x:y"
string(1) "x"
string(1) "y"
string(33) "https://user:pw@example.com/a?q#f"
string(29) "http://x:y@other.test/p/q?n=1"
string(30) "http://x:y@other.test:8080/p/q"
NULL
string(0) ""
withScheme: Uri\InvalidUriException: The specified scheme is malformed
withScheme: Uri\InvalidUriException: The specified scheme is malformed
withHost: Uri\InvalidUriException: The specified host is malformed
withHost: object(Uri\Rfc3986\Uri)#5 (8) {
  ["scheme"]=>
  string(4) "http"
  ["username"]=>
  string(1) "x"
  ["password"]=>
  string(1) "y"
  ["host"]=>
  string(0) ""
  ["port"]=>
  int(8080)
  ["path"]=>
  string(4) "/p/q"
  ["query"]=>
  string(3) "n=1"
  ["fragment"]=>
  NULL
}

withPort: Uri\InvalidUriException: The specified port is malformed
withPort: object(Uri\Rfc3986\Uri)#3 (8) {
  ["scheme"]=>
  string(4) "http"
  ["username"]=>
  string(1) "x"
  ["password"]=>
  string(1) "y"
  ["host"]=>
  string(10) "other.test"
  ["port"]=>
  int(65536)
  ["path"]=>
  string(4) "/p/q"
  ["query"]=>
  string(3) "n=1"
  ["fragment"]=>
  NULL
}

withPath: Uri\InvalidUriException: The specified path is malformed
withQuery: Uri\InvalidUriException: The specified query is malformed
withFragment: Uri\InvalidUriException: The specified fragment is malformed
string(34) "http://x:y@other.test:8080/p/q?n=1"
string(30) "http://x:y@other.test:8080?n=1"
string(31) "http://x:y@other.test:8080/?n=1"
'sub/x' => string(29) "https://example.com/dir/sub/x"
'/abs' => string(23) "https://example.com/abs"
'//h/p' => string(11) "https://h/p"
'?q2' => string(31) "https://example.com/dir/file?q2"
'#f2' => string(33) "https://example.com/dir/file?a#f2"
'' => string(30) "https://example.com/dir/file?a"
'../up/./x' => string(24) "https://example.com/up/x"
'g;x?y#z' => string(31) "https://example.com/dir/g;x?y#z"
Uri\InvalidUriException: The specified base URI must be absolute
Uri\InvalidUriException: The port is out of range
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn whatwg_parse() {
    super::assert_php(
        r#"<?php
// Uri\WhatWg\Url::parse(): success, failure, soft errors, getters, string forms
function show(?Uri\WhatWg\Url $u): void
{
    if ($u === null) {
        var_dump(null);
        return;
    }
    var_dump($u);
    foreach ([
        'getScheme', 'getUsername', 'getPassword', 'getAsciiHost', 'getUnicodeHost',
        'getPort', 'getPath', 'getQuery', 'getFragment',
    ] as $g) {
        echo $g, ': ';
        var_dump($u->$g());
    }
    var_dump($u->toAsciiString(), $u->toUnicodeString());
}

show(Uri\WhatWg\Url::parse(" https://User:Pw@example.com:8443/a/../b?q=1#f "));
show(Uri\WhatWg\Url::parse("https://🐘.com/🐘?🐘=🐘"));
show(Uri\WhatWg\Url::parse("//example.com/x", Uri\WhatWg\Url::parse("https://base.test/dir/")));
show(Uri\WhatWg\Url::parse("mailto:user@example.com"));
show(Uri\WhatWg\Url::parse("file:///C:/x"));

// failures: no soft errors -> exception, with soft errors -> null + error list
foreach (["🐘", "https://", "https://example.com:99999/", "https://1.2.3.4.5/"] as $bad) {
    try {
        show(Uri\WhatWg\Url::parse($bad));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
        if ($e instanceof Uri\WhatWg\InvalidUrlException) {
            var_dump($e->errors);
        }
    }
    $errs = [];
    var_dump(Uri\WhatWg\Url::parse($bad, null, $errs));
    var_dump($errs);
}

// soft errors on a successful parse
$errs = [];
show(Uri\WhatWg\Url::parse(" https://example.org/a b ", null, $errs));
var_dump($errs);

// base url of the wrong type / non-object
foreach ([new stdClass(), 5, null] as $base) {
    try {
        var_dump(Uri\WhatWg\Url::parse("/x", $base));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
"#,
        r#"object(Uri\WhatWg\Url)#1 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  string(4) "User"
  ["password"]=>
  string(2) "Pw"
  ["host"]=>
  string(11) "example.com"
  ["port"]=>
  int(8443)
  ["path"]=>
  string(2) "/b"
  ["query"]=>
  string(3) "q=1"
  ["fragment"]=>
  string(1) "f"
}
getScheme: string(5) "https"
getUsername: string(4) "User"
getPassword: string(2) "Pw"
getAsciiHost: string(11) "example.com"
getUnicodeHost: string(11) "example.com"
getPort: int(8443)
getPath: string(2) "/b"
getQuery: string(3) "q=1"
getFragment: string(1) "f"
string(40) "https://User:Pw@example.com:8443/b?q=1#f"
string(40) "https://User:Pw@example.com:8443/b?q=1#f"
object(Uri\WhatWg\Url)#1 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(12) "xn--go8h.com"
  ["port"]=>
  NULL
  ["path"]=>
  string(13) "/%F0%9F%90%98"
  ["query"]=>
  string(25) "%F0%9F%90%98=%F0%9F%90%98"
  ["fragment"]=>
  NULL
}
getScheme: string(5) "https"
getUsername: NULL
getPassword: NULL
getAsciiHost: string(12) "xn--go8h.com"
getUnicodeHost: string(8) "🐘.com"
getPort: NULL
getPath: string(13) "/%F0%9F%90%98"
getQuery: string(25) "%F0%9F%90%98=%F0%9F%90%98"
getFragment: NULL
string(59) "https://xn--go8h.com/%F0%9F%90%98?%F0%9F%90%98=%F0%9F%90%98"
string(55) "https://🐘.com/%F0%9F%90%98?%F0%9F%90%98=%F0%9F%90%98"
object(Uri\WhatWg\Url)#2 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(11) "example.com"
  ["port"]=>
  NULL
  ["path"]=>
  string(2) "/x"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
getScheme: string(5) "https"
getUsername: NULL
getPassword: NULL
getAsciiHost: string(11) "example.com"
getUnicodeHost: string(11) "example.com"
getPort: NULL
getPath: string(2) "/x"
getQuery: NULL
getFragment: NULL
string(21) "https://example.com/x"
string(21) "https://example.com/x"
object(Uri\WhatWg\Url)#2 (8) {
  ["scheme"]=>
  string(6) "mailto"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  NULL
  ["port"]=>
  NULL
  ["path"]=>
  string(16) "user@example.com"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
getScheme: string(6) "mailto"
getUsername: NULL
getPassword: NULL
getAsciiHost: NULL
getUnicodeHost: NULL
getPort: NULL
getPath: string(16) "user@example.com"
getQuery: NULL
getFragment: NULL
string(23) "mailto:user@example.com"
string(23) "mailto:user@example.com"
object(Uri\WhatWg\Url)#2 (8) {
  ["scheme"]=>
  string(4) "file"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(0) ""
  ["port"]=>
  NULL
  ["path"]=>
  string(5) "/C:/x"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
getScheme: string(4) "file"
getUsername: NULL
getPassword: NULL
getAsciiHost: string(0) ""
getUnicodeHost: string(0) ""
getPort: NULL
getPath: string(5) "/C:/x"
getQuery: NULL
getFragment: NULL
string(12) "file:///C:/x"
string(12) "file:///C:/x"
NULL
NULL
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#1 (3) {
    ["context"]=>
    string(4) "🐘"
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::MissingSchemeNonRelativeUrl)
    ["failure"]=>
    bool(true)
  }
}
NULL
NULL
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#2 (3) {
    ["context"]=>
    string(0) ""
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::HostMissing)
    ["failure"]=>
    bool(true)
  }
}
NULL
NULL
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#1 (3) {
    ["context"]=>
    string(1) "/"
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::PortOutOfRange)
    ["failure"]=>
    bool(true)
  }
}
NULL
NULL
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#2 (3) {
    ["context"]=>
    string(1) "5"
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::Ipv4TooManyParts)
    ["failure"]=>
    bool(true)
  }
}
object(Uri\WhatWg\Url)#2 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(11) "example.org"
  ["port"]=>
  NULL
  ["path"]=>
  string(6) "/a%20b"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
getScheme: string(5) "https"
getUsername: NULL
getPassword: NULL
getAsciiHost: string(11) "example.org"
getUnicodeHost: string(11) "example.org"
getPort: NULL
getPath: string(6) "/a%20b"
getQuery: NULL
getFragment: NULL
string(25) "https://example.org/a%20b"
string(25) "https://example.org/a%20b"
array(3) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#1 (3) {
    ["context"]=>
    string(3) " b "
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::InvalidUrlUnit)
    ["failure"]=>
    bool(false)
  }
  [1]=>
  object(Uri\WhatWg\UrlValidationError)#8 (3) {
    ["context"]=>
    string(1) " "
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::InvalidUrlUnit)
    ["failure"]=>
    bool(false)
  }
  [2]=>
  object(Uri\WhatWg\UrlValidationError)#9 (3) {
    ["context"]=>
    string(25) " https://example.org/a b "
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::InvalidUrlUnit)
    ["failure"]=>
    bool(false)
  }
}
TypeError: Uri\WhatWg\Url::parse(): Argument #2 ($baseUrl) must be of type ?Uri\WhatWg\Url, stdClass given
TypeError: Uri\WhatWg\Url::parse(): Argument #2 ($baseUrl) must be of type ?Uri\WhatWg\Url, int given
NULL
"#.as_bytes(),
        0,
    );
}

#[test]
fn whatwg_write() {
    super::assert_php(
        r##"<?php
// Uri\WhatWg\Url writers/resolve(): immutability, write errors, soft errors
$u = Uri\WhatWg\Url::parse("https://user:pw@example.com/a?q#f");
$v = $u->withScheme("http")
    ->withUsername("bob")
    ->withPassword(null)
    ->withHost("other.test")
    ->withPort(8080)
    ->withPath("/p q")
    ->withQuery("n=1 2")
    ->withFragment("fr ag");
var_dump($v->toAsciiString());
var_dump($u->toAsciiString());
var_dump($v->withUsername(null)->withPassword("s:1")->toAsciiString());
var_dump($v->withPort(null)->withQuery(null)->withFragment(null)->toAsciiString());

foreach ([
    ['withScheme', '1http'], ['withScheme', 'ht tp'], ['withHost', 'exa mple.com'],
    ['withHost', ''], ['withPort', -1], ['withPort', 65536], ['withPort', "80x"],
    ['withPath', "\xff"], ['withQuery', "\x00"], ['withUsername', "a\x00b"],
] as [$m, $arg]) {
    try {
        echo "$m: ";
        var_dump($v->$m($arg)->toAsciiString());
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
var_dump($v->toAsciiString());

// soft errors: the constructor still throws, and the list lands on the exception
$soft = [];
try {
    new Uri\WhatWg\Url("https://1.2.3.4.5/", null, $soft);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
    var_dump($soft, $e->errors);
}

// resolve(): relative references, absolute URLs, failures
$base = Uri\WhatWg\Url::parse("https://example.com/dir/file?a#f");
foreach (["sub/x", "/abs", "//h/p", "?q2", "#f2", "", "../up/./x", "http://other.test/y"] as $rel) {
    echo var_export($rel, true), " => ";
    var_dump($base->resolve($rel)->toAsciiString());
}
foreach (["http://h:99999/", "https://1.2.3.4.5/", "🐘"] as $bad) {
    try {
        var_dump($base->resolve($bad));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
    $errs = [];
    try {
        var_dump($base->resolve($bad, $errs));
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
        var_dump($errs);
    }
}

// equals() and clone
$a = Uri\WhatWg\Url::parse("https://example.com/a#f1");
$b = Uri\WhatWg\Url::parse("https://example.com/a#f2");
var_dump($a->equals($b), $a->equals($b, Uri\UriComparisonMode::IncludeFragment));
try {
    var_dump($a->equals(Uri\Rfc3986\Uri::parse("https://example.com/a")));
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
$c = clone $a;
var_dump($c->equals($a), (clone $a)->withFragment("z")->toAsciiString(), $a->toAsciiString());

$ser = serialize($a);
var_dump($ser);
$back = unserialize($ser);
var_dump($back->equals($a, Uri\UriComparisonMode::IncludeFragment), $back->toUnicodeString());
var_dump($back->getAsciiHost(), $back->getPort(), $back->getQuery(), $back->getFragment());
"##,
        r#"string(48) "http://bob@other.test:8080/p%20q?n=1%202#fr%20ag"
string(33) "https://user:pw@example.com/a?q#f"
string(51) "http://:s%3A1@other.test:8080/p%20q?n=1%202#fr%20ag"
string(27) "http://bob@other.test/p%20q"
withScheme: Uri\WhatWg\InvalidUrlException: The specified scheme is malformed
withScheme: Uri\WhatWg\InvalidUrlException: The specified scheme is malformed
withHost: Uri\WhatWg\InvalidUrlException: The specified host is malformed (DomainInvalidCodePoint)
withHost: Uri\WhatWg\InvalidUrlException: The specified host is malformed (HostMissing)
withPort: Uri\WhatWg\InvalidUrlException: The specified port is malformed
withPort: Uri\WhatWg\InvalidUrlException: The specified port is malformed (PortOutOfRange)
withPort: TypeError: Uri\WhatWg\Url::withPort(): Argument #1 ($port) must be of type ?int, string given
withPath: string(46) "http://bob@other.test:8080/%FF?n=1%202#fr%20ag"
withQuery: string(44) "http://bob@other.test:8080/p%20q?%00#fr%20ag"
withUsername: string(50) "http://a%00b@other.test:8080/p%20q?n=1%202#fr%20ag"
string(48) "http://bob@other.test:8080/p%20q?n=1%202#fr%20ag"
Uri\WhatWg\InvalidUrlException: The specified URI is malformed (Ipv4TooManyParts)
array(0) {
}
array(1) {
  [0]=>
  object(Uri\WhatWg\UrlValidationError)#2 (3) {
    ["context"]=>
    string(1) "5"
    ["type"]=>
    enum(Uri\WhatWg\UrlValidationErrorType::Ipv4TooManyParts)
    ["failure"]=>
    bool(true)
  }
}
'sub/x' => string(29) "https://example.com/dir/sub/x"
'/abs' => string(23) "https://example.com/abs"
'//h/p' => string(11) "https://h/p"
'?q2' => string(31) "https://example.com/dir/file?q2"
'#f2' => string(33) "https://example.com/dir/file?a#f2"
'' => string(30) "https://example.com/dir/file?a"
'../up/./x' => string(24) "https://example.com/up/x"
'http://other.test/y' => string(19) "http://other.test/y"
Uri\WhatWg\InvalidUrlException: The specified URI is malformed (PortOutOfRange)
Uri\WhatWg\InvalidUrlException: The specified URI is malformed (PortOutOfRange)
array(0) {
}
Uri\WhatWg\InvalidUrlException: The specified URI is malformed (Ipv4TooManyParts)
Uri\WhatWg\InvalidUrlException: The specified URI is malformed (Ipv4TooManyParts)
array(0) {
}
object(Uri\WhatWg\Url)#10 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(11) "example.com"
  ["port"]=>
  NULL
  ["path"]=>
  string(17) "/dir/%F0%9F%90%98"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
object(Uri\WhatWg\Url)#10 (8) {
  ["scheme"]=>
  string(5) "https"
  ["username"]=>
  NULL
  ["password"]=>
  NULL
  ["host"]=>
  string(11) "example.com"
  ["port"]=>
  NULL
  ["path"]=>
  string(17) "/dir/%F0%9F%90%98"
  ["query"]=>
  NULL
  ["fragment"]=>
  NULL
}
bool(true)
bool(false)
TypeError: Uri\WhatWg\Url::equals(): Argument #1 ($url) must be of type Uri\WhatWg\Url, Uri\Rfc3986\Uri given
bool(true)
string(23) "https://example.com/a#z"
string(24) "https://example.com/a#f1"
string(88) "O:14:"Uri\WhatWg\Url":2:{i:0;a:1:{s:3:"uri";s:24:"https://example.com/a#f1";}i:1;a:0:{}}"
bool(true)
string(24) "https://example.com/a#f1"
string(11) "example.com"
NULL
NULL
string(2) "f1"
"#.as_bytes(),
        0,
    );
}
