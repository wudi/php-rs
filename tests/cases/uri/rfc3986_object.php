<?php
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
