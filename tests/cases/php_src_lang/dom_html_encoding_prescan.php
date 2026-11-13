<?php
foreach ([
    '<meta charset=windows-1252>',
    '<MeTa ChArSeT=" windows-1252 ">',
    '<meta content="text/html; charset=windows-1252" http-equiv=content-type>',
    '<meta content="text/html; charset=windows-1252">',
    '<!-- <meta charset=windows-1252> -->',
    '<p title="<meta charset=windows-1252>">',
    '<meta charset=invalid><meta charset=windows-1252>',
    '<meta charset=windows-1252 charset=utf-8>',
    '<meta charset=windows-1252 content="charset=utf-8">',
    str_repeat(' ', 990) . '<meta charset=windows-1252>',
    '<meta charset=windows&#45;1252>',
    str_repeat(' ', 1000) . '<meta charset=windows-1252>',
    str_repeat(' ', 1024) . '<meta charset=windows-1252>',
] as $prefix) {
    $doc = Dom\HTMLDocument::createFromString($prefix . "<p>\x80</p>", LIBXML_NOERROR);
    var_dump($doc->charset, $doc->getElementsByTagName('p')->item(0)->textContent);
}
