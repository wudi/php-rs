<?php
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
