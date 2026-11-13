<?php
$detector = new finfo(FILEINFO_MIME_TYPE);
foreach ([
    "a,b,c\n1,2,3\n",
    "a,b\n1,2\n",
    "a,b,c\n1,2,3\npartial",
    "\"a\nline\",b,c\n\"a\"\"quote\",2,3\n",
    "a,b,c\n1,2\n",
    str_repeat("a,b,c\n", 10) . "mismatched,last\n",
    str_repeat("a,b,c\n", 9) . "mismatched,last\n",
] as $sample) {
    var_dump($detector->buffer($sample));
    var_dump($detector->buffer($sample, FILEINFO_NONE | FILEINFO_RAW));
}
