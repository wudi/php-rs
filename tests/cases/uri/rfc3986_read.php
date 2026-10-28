<?php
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
