<?php
// parse_url splits scheme/user/pass/host/port/path/query/fragment like url.c
foreach ([
    "http://user:pass@host:8080/p/a?q=1#frag",
    "//rel/path",
    "file:///c:/dir/file.txt",
    "mailto:me@example.com",
    "a.com:80/x",
    "http://[::1]:80/",
    "http://host:99999/",
    "http://host:abc/",
    "scheme:",
] as $u) {
    var_dump(parse_url($u));
}
var_dump(parse_url("http://h:81/p", PHP_URL_PORT));
var_dump(parse_url("http://h/p", PHP_URL_PORT));
