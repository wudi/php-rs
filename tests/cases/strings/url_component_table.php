<?php
foreach (['', '?', '#', '?#', '/p?q#f', '/?a#b?c', 'file:///a', '//host:0',
          "http://u:p@host:8123/a\tb?x\0#\x7f", 'http://[::1]:65536/'] as $url) {
    $parts = parse_url($url);
    var_dump($parts);
    if ($parts === false) continue;
    foreach (['scheme', 'host', 'port', 'user', 'pass', 'path', 'query', 'fragment'] as $id => $key) {
        if (parse_url($url, $id) !== ($parts[$key] ?? null)) echo "different $key\n";
    }
    $copy = $parts;
    unset($copy['query']);
    $copy[] = 'next';
    var_dump(key($parts), array_keys($copy));
}
