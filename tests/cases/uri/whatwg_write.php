<?php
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
