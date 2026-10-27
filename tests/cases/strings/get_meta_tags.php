<?php
// get_meta_tags tokenizes HTML just far enough for <meta name= content=>
// (file.c:2137); an unterminated attribute at EOF yields nothing, and parsing
// stops at </head>
$f = tempnam(sys_get_temp_dir(), "meta");
$cases = [
    "<meta name=\"author\" content=\"name\">\n<meta name=\"geo.position\" content=\"49.33\">\n</head>",
    "<html><head><meta name=\"AUTHOR\" content=\"a\"></head><meta name=\"late\" content=\"b\">",
    "<meta name=keywords content=php>",
    "<META NAME='au thor' CONTENT='x'>",
    "<meta <meta name=\"keywords\" content=\"php documentation\">",
    "<meta name=\"author\" content=\"name\"",
    "",
    "<>",
    "<meta<<<<<",
];
foreach ($cases as $html) {
    file_put_contents($f, $html);
    var_dump(get_meta_tags($f));
}
unlink($f);
var_dump(get_meta_tags("/nonexistent-meta-tags-file.html"));
