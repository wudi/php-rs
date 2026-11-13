<?php
$description = new finfo(FILEINFO_NONE);
$encoding = new finfo(FILEINFO_MIME_ENCODING);
foreach ([
    "Hello\x85world\n",
    "Caf\xE9\n",
    "Hello\x80world\n",
    "+/v8-Hello\n",
    "\xEF\xBB\xBFHello\n",
    "Caf\xC3\xA9\xE2\x82",
    "Caf\xC3\xA9\xED\xA0",
    "\xFF\xFEA\0\x3D\xD8\0\xDE",
    "\xFE\xFF\0A\xD8\x3D\xDE\0",
    "\xFF\xFE\0\0A\0\0\0",
    "\0\0\xFE\xFF\0\0\0A",
    "\xC8\x85\x93\x93\x96\x25",
    "Hello\0world",
    "first\r\nsecond\rthird\nfourth\x85fifth\r",
    "final carriage return\r",
    "with \x1B[31mcolor and back\bspace\n",
    str_repeat('x', 300),
    str_repeat('x', 301),
    "short\n" . str_repeat('x', 301),
    "\0\0\xFE\xFF\x04\0\0\0",
    "\0\0\xFE\xFF\x80\0\0\0",
    str_repeat('a', 65533) . "\xC3\xA9\xF0\x9F\x98\x80",
] as $input) {
    var_dump($description->buffer($input), $encoding->buffer($input));
}
