<?php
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
