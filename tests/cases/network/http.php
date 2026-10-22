<?php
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
