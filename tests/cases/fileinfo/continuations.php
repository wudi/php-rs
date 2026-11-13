<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-cont');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
>4 byte =1 one
>>5 byte =2 nested
>>>6 byte =3 deep
>>5 default x fallback
>4 default x neither
>4 clear x
>4 default x reset
>4 byte !9 not-nine
>4 use named
0 name named
>0 byte =1 named-one
>1 byte =2 named-two
0 string/b ELSE other
>4 if byte =1 conditional-one
>4 elif byte =2 conditional-two
>4 else byte x conditional-other
MAGIC
    );
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE, FILEINFO_MIME_TYPE] as $flags) {
        $detector = new finfo($flags, $magic);
        foreach (["HEAD\x01\x02\x03", "HEAD\x01\x07\x03", "HEAD\x09\0", "HEAD\0", "ELSE\x01\0", "ELSE\x02\0", "ELSE\x03\0"] as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
