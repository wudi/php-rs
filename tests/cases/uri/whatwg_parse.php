<?php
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
