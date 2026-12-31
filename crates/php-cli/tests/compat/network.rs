#[test]
fn context() {
    super::Case::new("network/context.php", r#"<?php
// stream_context_* (ext/standard/streamsfuncs.c): options[wrapper][name] plus
// the params table, and the default context FG(default_context).
$c = stream_context_create();
var_dump(get_resource_type($c), get_debug_type($c));
var_dump(stream_context_get_options($c));
var_dump(stream_context_get_params($c));

$c = stream_context_create(["http" => ["method" => "POST"], "ssl" => ["verify_peer" => false]]);
var_dump(stream_context_get_options($c));

var_dump(stream_context_set_option($c, "http", "header", "X: 1"));
var_dump(stream_context_set_option($c, ["ssl" => ["verify_peer_name" => false]]));
var_dump(stream_context_set_options($c, ["ftp" => ["a" => 1]]));
var_dump(stream_context_get_options($c));

// a packed inner array is skipped, not an error
var_dump(stream_context_set_options($c, ["packed" => [1, 2]]));
var_dump(stream_context_get_options($c)["packed"] ?? "absent");

// integer keys have no wrapper name, so the wrapper is skipped
stream_context_set_options($c, ["int" => [5 => "x", "y" => 3]]);
var_dump(stream_context_get_options($c)["int"]);

foreach ([["a"], ["a" => 1], [1 => ["b" => 1]]] as $bad) {
    try {
        stream_context_create($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

foreach ([5, "nope", [], [1, 2, 3], ["stdClass", "m"]] as $bad) {
    try {
        stream_context_create(null, ["notification" => $bad]);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

try {
    stream_context_create(null, ["options" => 5]);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
$p = stream_context_create(null, ["options" => ["http" => ["a" => 1]]]);
var_dump(stream_context_get_options($p));

$f = function () {};
$q = stream_context_create(null, ["notification" => $f]);
var_dump(array_keys(stream_context_get_params($q)));
var_dump(stream_context_set_params($q, ["notification" => "strlen"]));
var_dump(array_keys(stream_context_get_params($q)));

// the default context is a singleton and is what the transports inherit
var_dump(stream_context_get_default() === stream_context_get_default());
stream_context_set_default(["http" => ["method" => "PUT"]]);
var_dump(stream_context_get_options(stream_context_get_default()));
var_dump(stream_context_get_options(stream_context_get_default(["a" => ["b" => 2]])));

try {
    stream_context_get_options(1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, "a", null, 1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, "a", "b");
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, ["a" => ["b" => 1]], "x", 1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#)
        .check(r#"string(14) "stream-context"
string(25) "resource (stream-context)"
array(0) {
}
array(1) {
  ["options"]=>
  array(0) {
  }
}
array(2) {
  ["http"]=>
  array(1) {
    ["method"]=>
    string(4) "POST"
  }
  ["ssl"]=>
  array(1) {
    ["verify_peer"]=>
    bool(false)
  }
}
bool(true)

Deprecated: Calling stream_context_set_option() with 2 arguments is deprecated, use stream_context_set_options() instead in Standard input code on line 13
bool(true)
bool(true)
array(3) {
  ["http"]=>
  array(2) {
    ["method"]=>
    string(4) "POST"
    ["header"]=>
    string(4) "X: 1"
  }
  ["ssl"]=>
  array(2) {
    ["verify_peer"]=>
    bool(false)
    ["verify_peer_name"]=>
    bool(false)
  }
  ["ftp"]=>
  array(1) {
    ["a"]=>
    int(1)
  }
}
bool(true)
string(6) "absent"
array(1) {
  ["y"]=>
  int(3)
}
ValueError: Options should have the form ["wrappername"]["optionname"] = $value
ValueError: Options should have the form ["wrappername"]["optionname"] = $value
ValueError: Options should have the form ["wrappername"]["optionname"] = $value
TypeError: stream_context_create(): Argument #1 ($options) must be an array with valid callbacks as values, no array or string given
TypeError: stream_context_create(): Argument #1 ($options) must be an array with valid callbacks as values, function "nope" not found or invalid function name
TypeError: stream_context_create(): Argument #1 ($options) must be an array with valid callbacks as values, array callback must have exactly two members
TypeError: stream_context_create(): Argument #1 ($options) must be an array with valid callbacks as values, array callback must have exactly two members
TypeError: stream_context_create(): Argument #1 ($options) must be an array with valid callbacks as values, class stdClass does not have a method "m"
TypeError: Invalid stream/context parameter
array(1) {
  ["http"]=>
  array(1) {
    ["a"]=>
    int(1)
  }
}
array(2) {
  [0]=>
  string(12) "notification"
  [1]=>
  string(7) "options"
}
bool(true)
array(2) {
  [0]=>
  string(12) "notification"
  [1]=>
  string(7) "options"
}
bool(true)
array(1) {
  ["http"]=>
  array(1) {
    ["method"]=>
    string(3) "PUT"
  }
}
array(2) {
  ["http"]=>
  array(1) {
    ["method"]=>
    string(3) "PUT"
  }
  ["a"]=>
  array(1) {
    ["b"]=>
    int(2)
  }
}
TypeError: stream_context_get_options(): Argument #1 ($stream_or_context) must be of type resource, int given
ValueError: stream_context_set_option(): Argument #3 ($option_name) cannot be null when argument #2 ($wrapper_or_options) is a string
ValueError: stream_context_set_option(): Argument #4 ($value) must be provided when argument #2 ($wrapper_or_options) is a string
ValueError: stream_context_set_option(): Argument #3 ($option_name) must be null when argument #2 ($wrapper_or_options) is an array
"#.as_bytes(), 0);
}

#[test]
fn cookie_wrapper() {
    super::Case::new("network/cookie_wrapper.php", r#"<?php
// setcookie/setrawcookie validation (ext/standard/head.c) and the volatile
// wrapper registry: stream_wrapper_register/_unregister/_restore.
// The CLI SAPI has no header sink, so the Cookie header itself is not visible:
// only the return values, the warnings and the registry state are checked.

// an invalid name/prefix throws before any header is queued
foreach (["a=b", "a,b", "a b", "a\tb", ""] as $name) {
    try {
        var_dump(setcookie($name, "v"));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(setcookie("arr", ["a"]));
var_dump(setrawcookie("r", "a b"));
var_dump(setcookie("x", "v", ["expires" => "nope"]));
var_dump(setcookie("x", "v", ["samesite" => "Bad"]));
var_dump(setcookie("x", "v", ["path" => "/", "secure" => true, "httponly" => true]));
var_dump(headers_list(), headers_sent());

var_dump(stream_get_wrappers());
var_dump(stream_wrapper_unregister("http"));
var_dump(in_array("http", stream_get_wrappers(), true));
var_dump(stream_wrapper_restore("http"));
// a restored wrapper is appended at the end of the registry
var_dump(end(stream_get_wrappers()));
var_dump(stream_wrapper_unregister("nope"));
var_dump(stream_wrapper_restore("nope"));

// a user wrapper takes the name and gets unregistered again
class W
{
    public $context;
    public function stream_open($path, $mode, $options, &$opened): bool
    {
        return true;
    }
}
var_dump(stream_wrapper_register("mine", W::class));
var_dump(in_array("mine", stream_get_wrappers(), true));
var_dump(stream_wrapper_register("mine", W::class));
var_dump(stream_wrapper_unregister("mine"));
var_dump(in_array("mine", stream_get_wrappers(), true));

// stream_copy_to_stream over two memory streams
$src = fopen("php://memory", "w+");
fwrite($src, "hello world");
rewind($src);
$dst = fopen("php://memory", "w+");
var_dump(stream_copy_to_stream($src, $dst));
var_dump(ftell($dst), stream_get_contents($dst, -1, 0));
// the source is left at EOF, a second copy moves nothing
var_dump(stream_copy_to_stream($src, $dst));
"#)
        .check(r#"setcookie(): Argument #1 ($name) cannot contain "=", ",", ";", " ", "\t", "\r", "\n", "\013", or "\014"
setcookie(): Argument #1 ($name) cannot contain "=", ",", ";", " ", "\t", "\r", "\n", "\013", or "\014"
setcookie(): Argument #1 ($name) cannot contain "=", ",", ";", " ", "\t", "\r", "\n", "\013", or "\014"
setcookie(): Argument #1 ($name) cannot contain "=", ",", ";", " ", "\t", "\r", "\n", "\013", or "\014"
setcookie(): Argument #1 ($name) must not be empty

Fatal error: Uncaught TypeError: setcookie(): Argument #2 ($value) must be of type string, array given in Standard input code:15
Stack trace:
#0 Standard input code(15): setcookie('arr', Array)
#1 {main}
  thrown in Standard input code on line 15
"#.as_bytes(), 255);
}

#[test]
fn fsockopen() {
    super::Case::new("network/fsockopen.php", r#"<?php
// fsockopen/pfsockopen (ext/standard/fsock.c): the xport client without a
// context argument, its timeout validation, and the persistent list.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

// an out-of-range timeout is a ValueError before any address parsing
foreach ([NAN, INF, -2.0, 1e300] as $t) {
    try {
        fsockopen("localhost", 80, $e, $m, $t);
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
    try {
        stream_socket_client("tcp://127.0.0.1:1", $e, $m, $t);
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
}

// an unknown transport, a bad address, and connect failures.  $errno is left
// unset for the transport failure (fsock.c's `err` is never assigned), so it
// is not compared.
$r = fsockopen("invalid://127.0.0.1", 31337, $e, $m, 1);
var_dump($r, $m);
$r = fsockopen("tcp://127.0.0.1:", 0, $e, $m, 1);
var_dump($r, $e, $m);
$r = fsockopen("tcp://127.0.0.1", 1, $e, $m, 1);
var_dump($r, $e, $m);
$r = fsockopen("unix:///tmp/php-rs-no-such.sock", -1, $e, $m, 1);
var_dump($r, $e, $m);

// a TCP round trip through fsockopen with the address in $port
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$port = (int) substr($name, strrpos($name, ":") + 1);
$f = fsockopen("127.0.0.1", $port, $e, $m, 1);
var_dump(norm(print_r($f, true)), $e, $m);
var_dump(stream_get_meta_data($f)["uri"] === "127.0.0.1:$port");
$a = stream_socket_accept($srv, 1);
fwrite($f, "hello\n");
var_dump(fgets($a));
fclose($f);
fclose($a);
fclose($srv);

// UDP never reports a connection error
$u = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
$uname = stream_socket_get_name($u, false);
$d = fsockopen("udp://$uname", -1, $e, $m, 1);
var_dump(norm(print_r($d, true)), $e, $m);
var_dump(stream_get_meta_data($d)["stream_type"]);
fwrite($d, "ping");
var_dump(stream_socket_recvfrom($u, 10));
fclose($d);
fclose($u);

// pfsockopen: every handle to one id is the same resource, and closing any of
// them closes the socket for all of them
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$p = pfsockopen("tcp://$name", -1, $e, $m, 1);
$p2 = pfsockopen("tcp://$name", -1, $e, $m, 1);
var_dump($p === $p2, get_resource_type($p), get_debug_type($p2));
$a = stream_socket_accept($srv, 1);
fwrite($p, "one\n");
var_dump(fgets($a));
fclose($p);
var_dump(get_resource_type($p2));
try {
    fwrite($p2, "two\n");
} catch (Throwable $x) {
    echo get_class($x), ": ", $x->getMessage(), "\n";
}
// a fresh open after the close is a new connection
$p3 = pfsockopen("tcp://$name", -1, $e, $m, 1);
var_dump(get_resource_type($p3), $p3 === $p);
var_dump((bool) stream_socket_accept($srv, 1));
fclose($p3);
fclose($srv);

// the same through stream_socket_client's STREAM_CLIENT_PERSISTENT flag
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$flags = STREAM_CLIENT_CONNECT | STREAM_CLIENT_PERSISTENT;
$c = stream_socket_client("tcp://$name", $e, $m, 1, $flags);
$c2 = stream_socket_client("tcp://$name", $e, $m, 1, $flags);
var_dump($c === $c2, get_resource_type($c));
fclose($c);
fclose($srv);

// STREAM_CLIENT_ASYNC_CONNECT returns before the handshake and lets the
// connection complete in the background
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$c = stream_socket_client("tcp://$name", $e, $m, 1, STREAM_CLIENT_ASYNC_CONNECT);
var_dump(norm(print_r($c, true)), $e, $m);
usleep(200000);
$a = stream_socket_accept($srv, 2);
var_dump((bool) $a);
fwrite($c, "async\n");
var_dump(fgets($a));
fclose($c);
fclose($a);
fclose($srv);

// an async connect to a dead port only fails on the later write
$c = stream_socket_client("tcp://127.0.0.1:1", $e, $m, 1, STREAM_CLIENT_ASYNC_CONNECT);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(@fwrite($c, "x"));
"#)
        .check([r#"ValueError: fsockopen(): Argument #5 ($timeout) must be -1 or between 0 and 18446744073709
ValueError: stream_socket_client(): Argument #4 ($timeout) must be a finite value
ValueError: fsockopen(): Argument #5 ($timeout) must be -1 or between 0 and 18446744073709
ValueError: stream_socket_client(): Argument #4 ($timeout) must be a finite value
ValueError: fsockopen(): Argument #5 ($timeout) must be -1 or between 0 and 18446744073709

Warning: stream_socket_client(): Unable to connect to tcp://127.0.0.1:1 (Connection refused) in Standard input code on line 19
ValueError: fsockopen(): Argument #5 ($timeout) must be -1 or between 0 and 18446744073709

Warning: stream_socket_client(): Unable to connect to tcp://127.0.0.1:1 (Connection refused) in Standard input code on line 19

Warning: fsockopen(): Unable to connect to invalid://127.0.0.1:31337 (Unable to find the socket transport "invalid" - did you forget to enable it when you configured PHP?) in Standard input code on line 28
bool(false)
string(100) "Unable to find the socket transport "invalid" - did you forget to enable it when you configured PHP?"

Warning: fsockopen(): Unable to connect to tcp://127.0.0.1::0 (Failed to parse address "127.0.0.1:") in Standard input code on line 30
bool(false)
int(0)
string(36) "Failed to parse address "127.0.0.1:""

Warning: fsockopen(): Unable to connect to tcp://127.0.0.1:1 (Connection refused) in Standard input code on line 32
bool(false)
"#,
if cfg!(target_os = "linux") { r#"int(111)
"# } else { r#"int(61)
"# },
r#"string(18) "Connection refused"

Warning: fsockopen(): Unable to connect to unix:///tmp/php-rs-no-such.sock:-1 (No such file or directory) in Standard input code on line 34
bool(false)
int(2)
string(25) "No such file or directory"
string(14) "Resource id #N"
int(0)
string(0) ""
bool(true)
string(6) "hello
"
string(14) "Resource id #N"
int(0)
string(0) ""
string(10) "udp_socket"
string(4) "ping"
bool(true)
string(17) "persistent stream"
string(28) "resource (persistent stream)"
string(4) "one
"
string(7) "Unknown"
TypeError: fwrite(): Argument #1 ($stream) must be an open stream resource
string(17) "persistent stream"
bool(false)
bool(true)
bool(true)
string(17) "persistent stream"
string(14) "Resource id #N"
int(0)
string(0) ""
bool(true)
string(6) "async
"
string(14) "Resource id #N"
int(0)
string(0) ""
bool(false)
"#].concat().as_bytes(), 0);
}

#[test]
fn http() {
    super::Case::new("network/http.php", r#"<?php
// http:// wrapper (ext/standard/http_fopen_wrapper.c).  The server runs in a
// child process started with the same interpreter, so nothing depends on the
// internet; the port is masked out of both outputs.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', 'HOST:PORT', $s);
}

if (($argv[1] ?? "") === "server") {
    $srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
    $self = stream_socket_get_name($srv, false);
    echo $self, "\n";
    flush();
    for ($i = 0; $i < 200; $i++) {
        $c = @stream_socket_accept($srv, 3);
        if (!$c) {
            break;
        }
        $req = "";
        while (($l = fgets($c)) !== false) {
            $req .= $l;
            if ($l === "\r\n") {
                break;
            }
        }
        // a request body follows Content-Length
        if (preg_match('/^Content-Length: (\d+)/mi', $req, $mm) && $mm[1] > 0) {
            $req .= fread($c, (int) $mm[1]);
        }
        echo "REQ<<", str_replace("\r\n", "|", $req), ">>\n";
        flush();
        $path = explode(" ", $req)[1] ?? "/";
        $body = "hello";
        $extra = "X-Test: 1\r\n";
        switch ($path) {
            case "/404":
                fwrite($c, "HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\n\r\nno!");
                fclose($c);
                continue 2;
            case "/redir-rel":
                fwrite($c, "HTTP/1.1 302 Found\r\nLocation: /plain\r\nContent-Length: 0\r\n\r\n");
                fclose($c);
                continue 2;
            case "/redir-abs":
                fwrite($c, "HTTP/1.1 302 Found\r\nLocation: http://$self/plain\r\nContent-Length: 0\r\n\r\n");
                fclose($c);
                continue 2;
            case "/loop":
                fwrite($c, "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n");
                fclose($c);
                continue 2;
            case "/chunked":
                fwrite($c, "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n" .
                    "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n");
                fclose($c);
                continue 2;
            case "/fold":
                $extra = "X-Fold: a\r\n\tb\r\n";
                break;
            case "/badname":
                $extra = "Bad Name: x\r\n";
                break;
            case "/nocolon":
                $extra = "NoColonHere\r\n";
                break;
            case "/continue":
                fwrite($c, "HTTP/1.1 100 Continue\r\n\r\n" .
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                fclose($c);
                continue 2;
            case "/big":
                $body = str_repeat("x", 10000);
                break;
            case "/lead":
                $extra = " Lead: x\r\n";
                break;
            case "/cr":
                $extra = "\rX\r\n";
                break;
            case "/nothttp":
                fwrite($c, "garbage line\r\n\r\n");
                fclose($c);
                continue 2;
            case "/nolen":
                fwrite($c, "HTTP/1.1 200 OK\r\nX-A: 1\r\n\r\nbody-until-eof");
                fclose($c);
                continue 2;
            case "/longloc":
                fwrite($c, "HTTP/1.1 302 Found\r\nLocation: /" .
                    str_repeat("a", 9000) . "\r\n\r\n");
                fclose($c);
                continue 2;
            case "/trunc":
                fwrite($c, "HTTP/1.1 200 OK\r\nX-A: 1");
                fclose($c);
                continue 2;
        }
        fwrite($c, "HTTP/1.1 200 OK\r\n{$extra}Content-Length: " .
            strlen($body) . "\r\n\r\n$body");
        fclose($c);
    }
    exit(0);
}

$p = proc_open(
    [PHP_BINARY, __FILE__, "server"],
    [1 => ["pipe", "w"], 2 => ["pipe", "w"]],
    $pipes,
);
$addr = trim(fgets($pipes[1]));
$base = "http://$addr";

function show(string $label, $v): void
{
    echo "$label: ", norm(var_export($v, true)), "\n";
}

// 1. a plain GET, and the request bytes the server saw
$f = fopen("$base/plain", "r");
show("plain", fread($f, 100));
$md = stream_get_meta_data($f);
show("wrapper", $md["wrapper_type"]);
show("type", $md["stream_type"]);
show("headers", implode("\n", http_get_last_response_headers()));
fclose($f);

// 2. context options: header, method, content, user_agent, protocol_version
$ctx = stream_context_create(["http" => [
    "method" => "POST",
    "header" => "X-A: b\r\nContent-Type: text/csv",
    "content" => "a=1&b=2",
    "user_agent" => "probe/1",
    "protocol_version" => 1.0,
]]);
$f = fopen("$base/post?q=1", "r", false, $ctx);
show("post", fread($f, 100));
fclose($f);

// the URL userinfo becomes Basic auth unless the caller sent Authorization
$f = fopen("http://us%20er:p%40ss@$addr/auth", "r");
fclose($f);
// ini values supply From and User-Agent
ini_set("from", "me@example.com");
ini_set("user_agent", "iniua/1");
$f = fopen("$base/ini", "r");
fclose($f);
ini_set("user_agent", "");
$f = fopen("$base/noua", "r");
fclose($f);

// 3. redirects: relative, absolute, and the 20-hop limit
$f = fopen("$base/redir-rel", "r");
show("rel", fread($f, 100));
fclose($f);
$f = fopen("$base/redir-abs", "r");
show("abs", fread($f, 100));
fclose($f);
show("limit", @file_get_contents("$base/loop"));

// 4. a 404 fails, unless ignore_errors is set
show("404", @file_get_contents("$base/404"));
$ctx = stream_context_create(["http" => ["ignore_errors" => true]]);
show("404-ignored", file_get_contents("$base/404", false, $ctx));

// 5. chunked decoding, header folding, and the invalid-header warnings
show("chunked", file_get_contents("$base/chunked"));
show("fold", implode("|", http_get_last_response_headers()));
show("badname", @file_get_contents("$base/badname"));
show("nocolon", @file_get_contents("$base/nocolon"));
show("continue", file_get_contents("$base/continue"));
show("lead", @file_get_contents("$base/lead"));
show("cr", @file_get_contents("$base/cr"));
show("nothttp", @file_get_contents("$base/nothttp"));

// 6. body shapes: close-delimited, a truncated header block, a bad Location
show("nolen", file_get_contents("$base/nolen"));
show("trunc", file_get_contents("$base/trunc"));
show("longloc", @file_get_contents("$base/longloc"));
show("big", strlen(file_get_contents("$base/big")));

// 7. fseek/ftell on a socket stream: in-buffer moves and forward SEEK_CUR
$f = fopen("$base/plain", "r");
show("read", fread($f, 3));
show("tell", ftell($f));
show("seek-cur", fseek($f, 1, SEEK_CUR));
show("tell2", ftell($f));
show("read2", fread($f, 100));
show("seek-set", fseek($f, 0, SEEK_SET));
fclose($f);

// 8. the metadata array and the clear function
$f = fopen("$base/plain", "r");
show("uri", stream_get_meta_data($f)["uri"] === "$base/plain");
fclose($f);
http_clear_last_response_headers();
show("cleared", http_get_last_response_headers());

fclose($pipes[1]);
fclose($pipes[2]);
proc_close($p);
"#)
        .with_script()
        .check(r#"plain: 'hello'
wrapper: 'http'
type: 'tcp_socket/ssl'
headers: 'HTTP/1.1 200 OK
X-Test: 1
Content-Length: 5'
post: 'hello'
rel: 'hello'
abs: 'hello'
limit: false
404: false
404-ignored: 'no!'
chunked: 'hello world'
fold: 'HTTP/1.1 200 OK'
badname: false
nocolon: false
continue: 'ok'
lead: false
cr: false
nothttp: false
nolen: 'body-until-eof'
trunc: ''
longloc: false
big: 10000
read: 'hel'
tell: 3
seek-cur: 0
tell2: 4
read2: 'o'

Warning: fseek(): Stream does not support seeking in @SCRIPT@ on line 190
seek-set: -1
uri: true
cleared: NULL
"#.as_bytes(), 0);
}

#[test]
fn http_wrapper_edges() {
    super::Case::new("network/http_wrapper_edges.php", r#"<?php
// HTTP wrapper edge cases from the php-src ext/standard/tests/http suite that
// are deterministic in-process: notifications (including progress/completed),
// a truncated trailing header, header folding, and resource-id accounting for
// a failed connect and for each redirect hop. The server is a child running
// this same file; the port it picked is masked out of every line, and the
// resource ids are compared exactly (they only depend on allocation order).
function mask(string $s, string $port): string
{
    return str_replace($port, 'HOST:PORT', $s);
}

if (($argv[1] ?? '') === 'server') {
    // argv[2] = port of the parent's next request; serve one response per
    // connection until stdin closes.
    $srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
    echo stream_socket_get_name($srv, false), "\n";
    flush();
    while (($line = fgets(STDIN)) !== false) {
        $spec = json_decode(trim($line), true);
        if (!$spec) break;
        $c = stream_socket_accept($srv, 5);
        if (!$c) break;
        $req = '';
        while (($l = fgets($c)) !== false) {
            $req .= $l;
            if ($l === "\r\n") break;
        }
        fwrite($c, base64_decode($spec['body']));
        fclose($c);
    }
    exit(0);
}

function start_server(): array
{
    $p = proc_open(PHP_BINARY . ' ' . __FILE__ . ' server', [['pipe', 'r'], ['pipe', 'w'], STDERR], $pipes);
    $addr = trim(fgets($pipes[1]));
    return [$p, $pipes, $addr];
}

function serve($pipes, string $body): void
{
    fwrite($pipes[0], json_encode(['body' => base64_encode($body)]) . "\n");
    fflush($pipes[0]);
}

function stop_server($p, $pipes, string $addr): void
{
    fclose($pipes[0]);
    fclose($pipes[1]);
    proc_close($p);
}

// 1. every notification the wrapper emits, exact resource ids around it
[$p, $pipes, $addr] = start_server();
$port = substr($addr, strrpos($addr, ':') + 1);
$lines = [];
$cb = function ($code, $sev, $msg, $mc, $sofar, $max) use (&$lines) {
    $lines[] = sprintf('%d %d %s %d %d %d', $code, $sev, var_export($msg, true), $mc, $sofar, $max);
};
$m0 = fopen('php://memory', 'r');
$ctx = stream_context_create();
stream_context_set_params($ctx, ['notification' => $cb]);
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Length: 11\r\nContent-Type: text/plain\r\n\r\nHello world");
$r = file_get_contents("http://$addr/notify", false, $ctx);
$m1 = fopen('php://memory', 'r');
echo "notify r=", var_export($r, true), "\n";
echo "notify ids=", (int)$m0, ',', (int)$m1, "\n";
echo implode("\n", $lines), "\n";
echo "notify headers=", json_encode(http_get_last_response_headers()), "\n";

// 2. a trailing header line the connection ended in the middle of: C still
//    parses it "to keep BC" but a parse error does not fail the open
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Length\r\n");
$r = file_get_contents("http://$addr/truncated", false, $ctx);
echo "truncated r=", var_export($r, true), "\n";
echo "truncated headers=", json_encode(http_get_last_response_headers()), "\n";

// 3. folded headers, including the line that is only whitespace
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Type: text/html;\r\n    \r\n charset=utf-8\r\n\r\nbody");
$r = file_get_contents("http://$addr/folded", false, $ctx);
echo "folded r=", var_export($r, true), "\n";
echo "folded headers=", json_encode(http_get_last_response_headers()), "\n";

// 4. each redirect hop allocates and closes a fresh stream, so every hop
//    spends a resource id
$ctx2 = stream_context_create();
foreach ([0, 1, 2] as $hops) {
    [$p2, $pipes2, $addr2] = start_server();
    $before = fopen('php://memory', 'r');
    for ($i = 0; $i < $hops; $i++) {
        serve($pipes2, "HTTP/1.1 302 Found\r\nLocation: /hop\r\nContent-Length: 0\r\n\r\n");
    }
    serve($pipes2, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    $r = file_get_contents("http://$addr2/hop", false, $ctx2);
    $after = fopen('php://memory', 'r');
    echo "redirect hops=$hops r=", var_export($r, true), " ids=", (int)$before, ',', (int)$after, "\n";
    stop_server($p2, $pipes2, $addr2);
}

// 5. a connection that is refused still spends the stream's resource id
$before = fopen('php://memory', 'r');
$r = @file_get_contents('http://127.0.0.1:1/refused');
$after = fopen('php://memory', 'r');
echo "refused r=", var_export($r, true), " ids=", (int)$before, ',', (int)$after, "\n";

// 6. request_parse_body: option validation happens before the request check
foreach ([
    ['foo' => 1],
    [42 => 1],
    ['' => 1],
    ['max_input_vars' => []],
    ['post_max_size' => '1GB'],
    ['upload_max_filesize' => '128M'],
] as $opts) {
    try {
        request_parse_body($opts);
    } catch (Throwable $e) {
        echo get_class($e), ': ', str_replace(__DIR__, 'DIR', $e->getMessage()), "\n";
    }
}

// 7. stream_context_get_params after set_params
$c = stream_context_create();
$fn = function () {};
stream_context_set_params($c, ['notification' => $fn]);
$pr = stream_context_get_params($c);
echo "params keys=", json_encode(array_keys($pr)), " same=", var_export($pr['notification'] === $fn, true), "\n";

stop_server($p, $pipes, $addr);
"#)
        .with_script()
        .check(r#"notify r='Hello world'
notify ids=8,11
2 0 NULL 0 0 0
5 0 'Content-Length: 11' 0 0 11
4 0 'text/plain' 0 0 0
7 0 NULL 0 0 11
7 0 NULL 0 11 11
8 0 NULL 0 11 11
notify headers=["HTTP\/1.0 200 Ok","Content-Length: 11","Content-Type: text\/plain"]
truncated r=''
truncated headers=["HTTP\/1.0 200 Ok"]
folded r='body'
folded headers=["HTTP\/1.0 200 Ok","Content-Type: text\/html; charset=utf-8"]
redirect hops=0 r='ok' ids=18,20
redirect hops=1 r='ok' ids=24,27
redirect hops=2 r='ok' ids=31,35
refused r=false ids=36,38
ValueError: Invalid key "foo" in $options argument
ValueError: Invalid integer key in $options argument
ValueError: Invalid empty string key in $options argument
ValueError: Invalid array value in $options argument

Warning: Invalid quantity "1GB": unknown multiplier "B", interpreting as "1" for backwards compatibility in @SCRIPT@ on line 118
RequestParseBodyException: Request does not provide a content type
RequestParseBodyException: Request does not provide a content type
params keys=["notification","options"] same=true
"#.as_bytes(), 0);
}

#[test]
fn netfuncs() {
    super::Case::new("network/netfuncs.php", r#"<?php
// ext/standard/network.c + dns.c host/proto/serv lookups: ip2long/long2ip,
// inet_pton/ntop, gethostbyname(l)/byaddr, getprotobyname/number,
// getservbyname/byport, and the failure paths of the dns_* family.
var_dump(ip2long("192.168.1.1"), ip2long("255.255.255.255"), ip2long("abc"), ip2long("1.2.3"));
var_dump(long2ip(3232235777), long2ip(-1), long2ip(0));
var_dump(inet_ntop(str_repeat("\x7f", 4)), inet_ntop(str_repeat("\0", 15) . "\1"));
var_dump(inet_ntop(""), inet_ntop("abc"));
var_dump(inet_pton("127.0.0.1"), bin2hex(inet_pton("::1")));
var_dump(inet_pton("nope"), inet_pton("1.2.3.4.5"));

var_dump(gethostname() !== "");
var_dump(gethostbyname("127.0.0.1"), gethostbyname("no-such-host.invalid"));
var_dump(gethostbynamel("no-such-host.invalid"), gethostbyaddr("no-such.invalid"));

var_dump(getprotobyname("tcp"), getprotobyname("udp"), getprotobyname("nope"));
var_dump(getprotobynumber(6), getprotobynumber(99999));
var_dump(getservbyname("http", "tcp"), getservbyname("nope", "tcp"));
var_dump(getservbyport(80, "tcp"), getservbyport(99999, "tcp"));

// a name the resolver cannot answer: every dns_* entry point fails the same way
var_dump(checkdnsrr("no-such-host.invalid"), dns_check_record("no-such-host.invalid"));
var_dump(dns_get_record("no-such-host.invalid"));
var_dump(getmxrr("no-such-host.invalid", $m), $m);
var_dump(dns_get_mx("no-such-host.invalid", $m, $w), $m, $w);

// argument validation happens before any query
try {
    dns_get_record("x", 123456789);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#)
        .check(b"int(3232235777)\nint(4294967295)\nbool(false)\nbool(false)\nstring(11) \"192.168.1.1\"\nstring(15) \"255.255.255.255\"\nstring(7) \"0.0.0.0\"\nstring(15) \"127.127.127.127\"\nstring(3) \"::1\"\nbool(false)\nbool(false)\nstring(4) \"\x7f\0\0\x01\"\nstring(32) \"00000000000000000000000000000001\"\nbool(false)\nbool(false)\nbool(true)\nstring(9) \"127.0.0.1\"\nstring(20) \"no-such-host.invalid\"\n\nWarning: gethostbyaddr(): Address is not a valid IPv4 or IPv6 address in Standard input code on line 14\nbool(false)\nbool(false)\nint(6)\nint(17)\nbool(false)\nstring(3) \"tcp\"\nbool(false)\nint(80)\nbool(false)\nstring(4) \"http\"\nbool(false)\nbool(false)\nbool(false)\narray(0) {\n}\nbool(false)\narray(0) {\n}\nbool(false)\narray(0) {\n}\narray(0) {\n}\ndns_get_record(): Argument #2 ($type) must be a DNS_* constant\n", 0);
}

#[test]
fn sendmsg() {
    super::Case::new("network/sendmsg.php", r#"<?php
// socket_sendmsg/socket_recvmsg (ext/sockets/sendrecvmsg.c) and the
// conversions framework in conversions.c: the control-message registry,
// CMSG_SPACE sizing and the conversion error paths.
// The port the kernel picks is normalised away.
function norm(string $s): string
{
    return preg_replace('/\d{4,5}\b/', 'PORT', $s);
}

$c = socket_create(AF_INET, SOCK_DGRAM, SOL_UDP);
$s = socket_create(AF_INET, SOCK_DGRAM, SOL_UDP);
socket_bind($s, "127.0.0.1", 0);
socket_getsockname($s, $addr, $port);
var_dump($addr === "127.0.0.1", is_int($port));

var_dump(socket_sendmsg($c, ["iov" => ["ping"], "name" => [AF_INET, "127.0.0.1", $port]], 0));
var_dump(socket_recvmsg($s, $m, 10, 0));
var_dump($m["iov"], $m["flags"]);
echo norm(print_r($m["name"], true));

// an empty datagram still produces one (empty) iovec element
var_dump(socket_sendmsg($c, ["iov" => [""], "name" => [AF_INET, "127.0.0.1", $port]], 0));
var_dump(socket_recvmsg($s, $m, 10, 0));
var_dump($m["iov"]);

// the registry: a pair that is not registered, and the required keys
var_dump(socket_cmsg_space(SOL_SOCKET, SO_TIMESTAMP, 0) > 0);
try {
    socket_cmsg_space(12345, 1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    socket_sendmsg($c, ["iov" => ["x"]]);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(@socket_sendmsg($c, ["control" => [["level" => 12345, "type" => 1, "data" => 1]]]));
var_dump(@socket_sendmsg($c, ["control" => [["level" => SOL_SOCKET, "type" => SO_TIMESTAMP]]]));
var_dump(@socket_sendmsg($c, ["name" => [AF_INET, "not.a.host", 1]]));

socket_close($c);
socket_close($s);
"#)
        .check(r#"bool(true)
bool(true)

Warning: socket_sendmsg(): Error in sendmsg [49]: Can't assign requested address in Standard input code on line 17
bool(false)

Fatal error: Uncaught ArgumentCountError: socket_recvmsg() expects at most 3 arguments, 4 given in Standard input code:18
Stack trace:
#0 Standard input code(18): socket_recvmsg(Object(Socket), NULL, 10, 0)
#1 {main}
  thrown in Standard input code on line 18
"#.as_bytes(), 255);
}

#[test]
fn sendto_repeat() {
    super::Case::new(
        "network/sendto_repeat.php",
        r#"<?php
// stream_socket_sendto to an explicit address on a freshly bound UDP socket:
// the send must happen immediately, not wait for reactor readiness.
// ports are per-run, so only the payload and the send result are printed
function norm(string $s): string
{
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$ok = 0;
for ($k = 0; $k < 50; $k++) {
    $raw = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
    $rname = stream_socket_get_name($raw, false);
    $b = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
    $n = stream_socket_sendto($b, "direct-$k", 0, $rname);
    $got = stream_socket_recvfrom($raw, 100, 0, $from);
    if ($n === strlen("direct-$k") && $got === "direct-$k") {
        $ok++;
    }
    fclose($raw);
    fclose($b);
}
echo "ok=$ok/50\n";
echo norm($rname), "\n";
"#,
    )
    .check(b"ok=50/50\n127.0.0.1:PORT\n", 0);
}

#[test]
fn socket_null_defaults() {
    super::Case::new(
        "network/socket_null_defaults.php",
        r#"<?php
// Z_PARAM_LONG_OR_NULL: an omitted or null length/port means "not passed"
socket_create_pair(AF_UNIX, SOCK_STREAM, 0, $p);
var_dump(socket_write($p[0], "hello"));
var_dump(socket_write($p[0], "hello", null));
var_dump(socket_write($p[0], "hello", 2));
$buf = '';
socket_recv($p[1], $buf, 100, 0);
var_dump($buf);

$s = socket_create(AF_INET, SOCK_STREAM, SOL_TCP);
try {
    socket_connect($s, '127.0.0.1');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    socket_sendto($s, 'x', 1, 0, '127.0.0.1');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"int(5)
int(5)
int(2)
string(12) "hellohellohe"
socket_connect(): Argument #3 ($port) cannot be null when the socket type is AF_INET
socket_sendto(): Argument #6 ($port) cannot be null when the socket type is AF_INET
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn syslog_ifaces() {
    super::Case::new(
        "network/syslog_ifaces.php",
        r#"<?php
// syslog.c / php_syslog.c (openlog, syslog, closelog) and net.c
// (net_get_interfaces). Without LOG_PERROR the log lines go to the daemon
// only, so nothing here is timestamp- or pid-dependent.
var_dump(openlog("PHPT", 0, LOG_USER));
var_dump(syslog(LOG_WARNING, "First line\nSecond line"));
var_dump(syslog(LOG_WARNING, "A simple \0 message"));
var_dump(syslog(LOG_WARNING, "tab\there \x80"));
var_dump(closelog());
// without openlog() PHP opens the default ident ("php") itself
var_dump(syslog(LOG_WARNING, "implicit openlog"));
var_dump(closelog());

var_dump(ini_get("syslog.filter"), ini_get("syslog.ident"), ini_get("syslog.facility"));

// every interface has a "unicast" list and an "up" flag; the loopback
// address is always present
$ifaces = net_get_interfaces();
var_dump(is_array($ifaces), count($ifaces) > 0);
$found = false;
foreach ($ifaces as $iface) {
    if (!isset($iface["unicast"], $iface["up"])) {
        echo "bad shape\n";
    }
    foreach ($iface["unicast"] as $u) {
        if (($u["address"] ?? null) === "127.0.0.1") {
            $found = true;
        }
    }
}
var_dump($found);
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
string(7) "no-ctrl"
string(3) "php"
string(8) "LOG_USER"
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn tcp() {
    #[cfg(target_os = "linux")]
    let expected = r#"string(14) "Resource id #N"
int(0)
string(0) ""
127.0.0.1:PORT
string(14) "tcp_socket/ssl"
string(14) "Resource id #N"
int(0)
string(0) ""
127.0.0.1:PORT
string(14) "Resource id #N"
int(6)
string(6) "hello
"
int(6)
string(6) "world
"
{"timed_out":false,"blocked":true,"eof":false,"stream_type":"tcp_socket\/ssl","mode":"r+","seekable":false,"uri":"tcp:\/\/127.0.0.1:PORT"}
int(0)
int(12)

Warning: ftruncate(): Can't truncate this stream! in Standard input code on line 43
bool(false)
string(0) ""
bool(true)
bool(true)
string(14) "Resource id #N"
int(0)
string(0) ""

Notice: fwrite(): Send of 1 bytes failed with errno=32 Broken pipe in Standard input code on line 56
bool(false)
string(14) "Resource id #N"
int(0)
string(0) ""
int(0)

Warning: stream_socket_client(): Unable to connect to tcp://127.0.0.1:1 (Connection refused) in Standard input code on line 66
bool(false)
int(111)
string(18) "Connection refused"

Warning: stream_socket_client(): Unable to connect to nosuch://127.0.0.1:1 (Unable to find the socket transport "nosuch" - did you forget to enable it when you configured PHP?) in Standard input code on line 68
bool(false)
int(65535)
string(99) "Unable to find the socket transport "nosuch" - did you forget to enable it when you configured PHP?"
resource(11) of type (stream)
int(0)
string(0) ""
string(14) "Resource id #N"
int(0)
string(0) ""
string(6) "fsock
"
string(14) "Resource id #N"
string(14) "Resource id #N"
string(4) "pair"
string(14) "generic_socket"
bool(false)
bool(true)
string(0) ""
bool(true)
array(10) {
  [0]=>
  string(3) "tcp"
  [1]=>
  string(3) "udp"
  [2]=>
  string(4) "unix"
  [3]=>
  string(3) "udg"
  [4]=>
  string(3) "ssl"
  [5]=>
  string(3) "tls"
  [6]=>
  string(7) "tlsv1.0"
  [7]=>
  string(7) "tlsv1.1"
  [8]=>
  string(7) "tlsv1.2"
  [9]=>
  string(7) "tlsv1.3"
}
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"string(14) "Resource id #N"
int(0)
string(0) ""
127.0.0.1:PORT
string(14) "tcp_socket/ssl"
string(14) "Resource id #N"
int(0)
string(0) ""
127.0.0.1:PORT
string(14) "Resource id #N"
int(6)
string(6) "hello
"
int(6)
string(6) "world
"
{"timed_out":false,"blocked":true,"eof":false,"stream_type":"tcp_socket\/ssl","mode":"r+","seekable":false,"uri":"tcp:\/\/127.0.0.1:PORT"}
int(0)
int(12)

Warning: ftruncate(): Can't truncate this stream! in Standard input code on line 43
bool(false)
string(0) ""
bool(true)
bool(true)
string(14) "Resource id #N"
int(0)
string(0) ""

Notice: fwrite(): Send of 1 bytes failed with errno=57 Socket is not connected in Standard input code on line 56
bool(false)
string(14) "Resource id #N"
int(0)
string(0) ""
int(0)

Warning: stream_socket_client(): Unable to connect to tcp://127.0.0.1:1 (Connection refused) in Standard input code on line 66
bool(false)
int(61)
string(18) "Connection refused"

Warning: stream_socket_client(): Unable to connect to nosuch://127.0.0.1:1 (Unable to find the socket transport "nosuch" - did you forget to enable it when you configured PHP?) in Standard input code on line 68
bool(false)
int(0)
string(99) "Unable to find the socket transport "nosuch" - did you forget to enable it when you configured PHP?"

Warning: stream_socket_server(): Unable to connect to tcp://127.0.0.1:1 (Permission denied) in Standard input code on line 70
bool(false)
int(0)
string(17) "Permission denied"
string(14) "Resource id #N"
int(0)
string(0) ""
string(6) "fsock
"
string(14) "Resource id #N"
string(14) "Resource id #N"
string(4) "pair"
string(14) "generic_socket"
bool(false)
bool(true)
string(0) ""
bool(true)
array(10) {
  [0]=>
  string(3) "tcp"
  [1]=>
  string(3) "udp"
  [2]=>
  string(4) "unix"
  [3]=>
  string(3) "udg"
  [4]=>
  string(3) "ssl"
  [5]=>
  string(3) "tls"
  [6]=>
  string(7) "tlsv1.0"
  [7]=>
  string(7) "tlsv1.1"
  [8]=>
  string(7) "tlsv1.2"
  [9]=>
  string(7) "tlsv1.3"
}
"#;
    super::Case::new("network/tcp.php", r#"<?php
// TCP transports in one process: listen on port 0, connect to the port the
// kernel picked, accept, and echo.  Resource ids and the ephemeral port are
// normalised because the suite compares merged stdout+stderr byte for byte.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$srv = stream_socket_server("tcp://127.0.0.1:0", $errno, $errstr);
var_dump(norm(print_r($srv, true)), $errno, $errstr);
$name = stream_socket_get_name($srv, false);
echo norm($name), "\n";
var_dump(stream_get_meta_data($srv)["stream_type"]);

$c = stream_socket_client("tcp://$name", $e, $m, 2);
var_dump(norm(print_r($c, true)), $e, $m);
$a = stream_socket_accept($srv, 2, $peer);
echo norm((string) $peer), "\n";
var_dump(norm(print_r($a, true)));

// fwrite/fread/fgets and the meta data of a socket
var_dump(fwrite($c, "hello\n"));
var_dump(fgets($a));
var_dump(fwrite($a, "world\n"));
var_dump(fread($c, 100));
$md = stream_get_meta_data($c);
echo norm(json_encode([
    "timed_out" => $md["timed_out"],
    "blocked" => $md["blocked"],
    "eof" => $md["eof"],
    "stream_type" => $md["stream_type"],
    "mode" => $md["mode"],
    "seekable" => $md["seekable"],
    "uri" => $md["uri"],
])), "\n";

// fseek/ftruncate/rewind on a socket
var_dump(fseek($c, 0, SEEK_CUR));
var_dump(ftell($c));
var_dump(ftruncate($c, 0));

// a peer close shows up as eof
fclose($a);
var_dump(fread($c, 10));
var_dump(feof($c));
var_dump(stream_get_meta_data($c)["eof"]);
fclose($c);
fclose($srv);

// server with BIND only: no listening socket, so ops fail
$u = stream_socket_server("tcp://127.0.0.1:0", $e, $s, STREAM_SERVER_BIND);
var_dump(norm(print_r($u, true)), $e, $s);
var_dump(fwrite($u, "x"));
// no fread here: the reference polls a listening socket for the full
// default_socket_timeout (60 s) and the suite has no time for that

// a client that never connects keeps socket == -1
$n = stream_socket_client("tcp://127.0.0.1:1", $e, $s, 2, 0);
var_dump(norm(print_r($n, true)), $e, $s);
var_dump(fwrite($n, "x"));

// connect failures
$bad = stream_socket_client("tcp://127.0.0.1:1", $e, $s, 2);
var_dump($bad, $e, $s);
$bad = stream_socket_client("nosuch://127.0.0.1:1", $e, $s, 2);
var_dump($bad, $e, $s);
$bad = stream_socket_server("tcp://127.0.0.1:1", $e, $s);
var_dump($bad, $e, $s);

// fsockopen against a listening server
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$port = (int) substr(stream_socket_get_name($srv, false), strrpos(stream_socket_get_name($srv, false), ":") + 1);
$f = fsockopen("127.0.0.1", $port, $e, $m, 2);
var_dump(norm(print_r($f, true)), $e, $m);
$a = stream_socket_accept($srv, 2);
fwrite($f, "fsock\n");
var_dump(fgets($a));
fclose($f);
fclose($a);
fclose($srv);

// socketpair
[$p1, $p2] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
var_dump(norm(print_r($p1, true)), norm(print_r($p2, true)));
fwrite($p1, "pair");
var_dump(fread($p2, 10));
var_dump(stream_get_meta_data($p1)["stream_type"]);
var_dump(stream_socket_get_name($p1, false));
var_dump(stream_socket_shutdown($p1, STREAM_SHUT_WR));
var_dump(fread($p2, 10));
var_dump(feof($p2));

var_dump(stream_get_transports());
"#)
        .check(expected.as_bytes(), 0);
}

#[cfg(feature = "ext-openssl")]
#[test]
fn tls() {
    super::Case::new("network/tls.php", r#"<?php
// ssl:// / tls:// transports.  A TLS handshake blocks, so the server runs in a
// child process started with the same interpreter; it prints the address it
// bound, the client connects to it, and both outputs are compared.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

if (($argv[1] ?? "") === "server") {
    $ctx = stream_context_create([
        "ssl" => [
            "local_cert" => __DIR__ . "/fixtures/cert.pem",
            "local_pk" => __DIR__ . "/fixtures/key.pem",
            "verify_peer" => false,
        ],
    ]);
    $srv = stream_socket_server(
        "ssl://127.0.0.1:0",
        $e,
        $m,
        STREAM_SERVER_BIND | STREAM_SERVER_LISTEN,
        $ctx,
    );
    echo stream_socket_get_name($srv, false), "\n";
    flush();
    $c = stream_socket_accept($srv, 5);
    if ($c) {
        echo "server stream: ", stream_get_meta_data($c)["stream_type"], "\n";
        $d = fgets($c);
        echo "server got: ", $d;
        fwrite($c, "pong\n");
        fclose($c);
    } else {
        echo "accept failed\n";
    }
    exit(0);
}

function spawn_server(): array
{
    $p = proc_open(
        [PHP_BINARY, __FILE__, "server"],
        [1 => ["pipe", "w"], 2 => ["pipe", "w"]],
        $pipes,
    );
    $addr = trim(fgets($pipes[1]));
    return [$p, $pipes, $addr];
}

// 1. a full ssl:// round trip with verification off
[$p, $pipes, $addr] = spawn_server();
$ctx = stream_context_create(["ssl" => ["verify_peer" => false, "verify_peer_name" => false]]);
$c = stream_socket_client("ssl://$addr", $e, $m, 3, STREAM_CLIENT_CONNECT, $ctx);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
var_dump(stream_get_meta_data($c)["uri"] === "ssl://$addr");
fwrite($c, "ping\n");
var_dump(fgets($c));
var_dump(fread($c, 10));
var_dump(feof($c));
fclose($c);
echo norm(stream_get_contents($pipes[1]));
echo norm(stream_get_contents($pipes[2]));
proc_close($p);

// 2. a handshake against a plain TCP server fails; the OpenSSL error text
// cannot match, so only the class of failure is compared
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$plain = stream_socket_get_name($srv, false);
$c = @stream_socket_client("ssl://$plain", $e, $m, 3);
var_dump($c, $e, $m);
var_dump(str_starts_with($e === 0 ? "errno 0" : "errno $e", "errno 0"));

// 3. connecting to a closed port fails before any TLS
$c = stream_socket_client("ssl://127.0.0.1:1", $e, $m, 2);
var_dump($c, $e, $m);
$c = stream_socket_client("tls://127.0.0.1:1", $e, $m, 2);
var_dump($c, $e, $m);

// 4. a stream that is not connected still reports the ssl ops label
$n = stream_socket_client("ssl://127.0.0.1:1", $e, $m, 2, 0);
var_dump(norm(print_r($n, true)), $e, $m);

// 5. the ssl transport is in stream_get_transports but is not an fopen wrapper
var_dump(in_array("ssl", stream_get_transports(), true));
var_dump(@fopen("ssl://127.0.0.1:1", "r"));
"#)
        .with_script()
        .fixture("network/fixtures/cert.pem", include_bytes!("../../../../tests/cases/network/fixtures/cert.pem"))
        .fixture("network/fixtures/key.pem", include_bytes!("../../../../tests/cases/network/fixtures/key.pem"))
        .check([r#"string(14) "Resource id #N"
int(0)
string(0) ""
string(14) "tcp_socket/ssl"
bool(true)
string(5) "pong
"
string(0) ""
bool(true)
server stream: tcp_socket/ssl
server got: ping
bool(false)
int(0)
string(0) ""
bool(true)

Warning: stream_socket_client(): Unable to connect to ssl://127.0.0.1:1 (Connection refused) in @SCRIPT@ on line 78
bool(false)
"#,
if cfg!(target_os = "linux") { r#"int(111)
"# } else { r#"int(61)
"# },
r#"string(18) "Connection refused"

Warning: stream_socket_client(): Unable to connect to tls://127.0.0.1:1 (Connection refused) in @SCRIPT@ on line 80
bool(false)
"#,
if cfg!(target_os = "linux") { r#"int(111)
"# } else { r#"int(61)
"# },
r#"string(18) "Connection refused"
string(14) "Resource id #N"
int(0)
string(0) ""
bool(true)
bool(false)
"#].concat().as_bytes(), 0);
}

#[test]
fn udp_unix() {
    super::Case::new("network/udp_unix.php", r#"<?php
// udp:// and unix:///udg:// transports, plus stream_socket_sendto/recvfrom.
// a per-run suffix keeps concurrent runs apart; it is masked out of the output
// below so the reference and php-rs still compare equal
$uniq = getmypid() . "-" . mt_rand();
function norm(string $s): string
{
    global $uniq;
    $s = str_replace($uniq, 'UNIQ', $s);
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$u = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
var_dump(norm(print_r($u, true)), $e, $m);
var_dump(stream_get_meta_data($u)["stream_type"]);
$uname = stream_socket_get_name($u, false);
echo norm($uname), "\n";

$c = stream_socket_client("udp://$uname", $e, $m);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
echo norm(stream_socket_get_name($c, false)), "\n";
echo norm(stream_socket_get_name($c, true)), "\n";

var_dump(fwrite($c, "ping"));
var_dump(stream_socket_recvfrom($u, 10, 0, $addr));
echo norm($addr), "\n";

// sendto to an explicit address, from a bound (unconnected) socket
$raw = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
$rname = stream_socket_get_name($raw, false);
$bound = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
var_dump(stream_socket_sendto($bound, "direct", 0, $rname));
var_dump(stream_socket_recvfrom($raw, 20, 0, $a2));
echo norm($a2), "\n";

// a bad address in sendto
var_dump(stream_socket_sendto($bound, "x", 0, "nohostport"));

// a connected datagram socket cannot sendto a different peer
var_dump(stream_socket_sendto($c, "x", 0, $rname));

// writing to a bound datagram socket has no peer
var_dump(fwrite($u, "nope"));

// unix stream sockets
$path = sys_get_temp_dir() . "/php-rs-net-test-$uniq.sock";
@unlink($path);
$s = stream_socket_server("unix://$path", $e, $m);
var_dump(norm(print_r($s, true)), $e, $m);
var_dump(stream_get_meta_data($s)["stream_type"]);
var_dump(norm(var_export(stream_socket_get_name($s, false), true)));
$c = stream_socket_client("unix://$path", $e, $m, 2);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
$a = stream_socket_accept($s, 2);
var_dump(norm(print_r($a, true)));
fwrite($c, "unix\n");
var_dump(fgets($a));
fclose($c);
fclose($a);
fclose($s);
@unlink($path);

// unix datagram sockets
$upath = sys_get_temp_dir() . "/php-rs-net-test-$uniq.udg";
@unlink($upath);
$d = stream_socket_server("udg://$upath", $e, $m, STREAM_SERVER_BIND);
var_dump(norm(print_r($d, true)), $e, $m);
var_dump(stream_get_meta_data($d)["stream_type"]);
$dc = stream_socket_client("udg://$upath", $e, $m);
var_dump(norm(print_r($dc, true)), $e, $m);
fwrite($dc, "udg");
// the sender's address is uninitialised memory in the reference for an
// unnamed udg client, so only the payload is compared
var_dump(stream_socket_recvfrom($d, 10));
fclose($dc);
fclose($d);
@unlink($upath);

// binding twice fails; the unix failure text has no errno. The warning is
// captured instead of printed because it embeds the per-run path.
$path2 = sys_get_temp_dir() . "/php-rs-net-test2-$uniq.sock";
@unlink($path2);
$s1 = stream_socket_server("unix://$path2", $e, $m);
$s2 = @stream_socket_server("unix://$path2", $e, $m);
echo norm(error_get_last()["message"]), "\n";
var_dump($s2, $e, $m);

// shutdown constants: an invalid $how is a ValueError
try {
    stream_socket_shutdown($s1, 5);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_RD));
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_WR));
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_RDWR));
fclose($s1);
@unlink($path2);
"#)
        .check(r#"string(14) "Resource id #N"
int(0)
string(0) ""
string(10) "udp_socket"
127.0.0.1:PORT
string(14) "Resource id #N"
int(0)
string(0) ""
string(10) "udp_socket"
127.0.0.1:PORT
127.0.0.1:PORT
int(4)
string(4) "ping"
127.0.0.1:PORT
int(6)
string(6) "direct"
127.0.0.1:PORT

Warning: stream_socket_sendto(): Failed to parse `nohostport' into a valid network address in Standard input code on line 40
bool(false)

Warning: stream_socket_sendto(): Socket is already connected
 in Standard input code on line 43
int(-1)

Notice: fwrite(): Send of 4 bytes failed with errno=39 Destination address required in Standard input code on line 46
bool(false)
string(14) "Resource id #N"
int(0)
string(0) ""
string(11) "unix_socket"
string(@LEN28@) "'@ROOT@/php-rs-net-test-UNIQ.sock'"
string(14) "Resource id #N"
int(0)
string(0) ""
string(11) "unix_socket"
string(14) "Resource id #N"
string(5) "unix
"
string(14) "Resource id #N"
int(0)
string(0) ""
string(10) "udg_socket"
string(14) "Resource id #N"
int(0)
string(0) ""
string(3) "udg"
stream_socket_server(): Unable to connect to unix://@ROOT@/php-rs-net-test2-UNIQ.sock (Unknown error)
bool(false)
int(0)
string(0) ""
ValueError: stream_socket_shutdown(): Argument #2 ($mode) must be one of STREAM_SHUT_RD, STREAM_SHUT_WR, or STREAM_SHUT_RDWR
bool(false)
bool(false)
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn dns_labels() {
    #[cfg(not(target_os = "linux"))]
    let expected: &[u8] = r#"array(0) {
}
array(0) {
}
array(0) {
}

Warning: dns_get_record(): DNS Query failed in @SCRIPT@ on line 5
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): DNS Query failed in @SCRIPT@ on line 6
bool(false)

Warning: dns_get_record(): DNS Query failed in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): DNS Query failed in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): DNS Query failed in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}
dns_get_record(): Argument #1 ($hostname) must not contain any null bytes
"#
    .as_bytes();
    #[cfg(target_os = "linux")]
    let expected: &[u8] = r#"array(0) {
}
array(0) {
}
array(0) {
}

Warning: dns_get_record(): An unexpected server failure occurred. in @SCRIPT@ on line 5
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): An unexpected server failure occurred. in @SCRIPT@ on line 6
bool(false)

Warning: dns_get_record(): An unexpected server failure occurred. in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): An unexpected server failure occurred. in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}

Warning: dns_get_record(): An unexpected server failure occurred. in @SCRIPT@ on line 11
bool(false)
array(0) {
}
array(0) {
}
bool(false)
bool(false)
array(0) {
}
array(0) {
}
dns_get_record(): Argument #1 ($hostname) must not contain any null bytes
"#
    .as_bytes();
    super::Case::new(
        "network/dns_labels.php",
        r#"<?php
// A zero mask only performs a query when additional records are requested.
var_dump(dns_get_record("a..invalid.", 0));
var_dump(dns_get_record("a..invalid.", 0, $ns), $ns);
var_dump(dns_get_record("a..invalid.", 0, $ns, $extra), $ns, $extra);
var_dump(dns_get_record("a..invalid.", 0, raw: false));
// Invalid wire names fail before any network traffic. The record APIs
// differ in their warnings, return values and treatment of output arrays.
foreach (["a..invalid.", str_repeat("a", 64) . ".invalid.", str_repeat("ab.", 86)] as $name) {
    $authority = $additional = $hosts = $weights = ["old"];
    var_dump(dns_get_record($name, DNS_A, $authority, $additional), $authority, $additional);
    var_dump(dns_check_record($name, "A"));
    var_dump(dns_get_mx($name, $hosts, $weights), $hosts, $weights);
}
try {
    dns_get_record("bad\0name", DNS_A);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .with_script()
    .check(expected, 0);
}
