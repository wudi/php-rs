<?php
// Regex/search/DER views and numeric snapshots follow the active input view.
$magic = tempnam(sys_get_temp_dir(), 'finfo-views');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
>4 regex/32/b ABC regex=[%s]
>>&0 string/b TAIL regex-next
>4 search/16/b ABC search=[%s]
>>&0 string/b TAIL search-next
>4 lelong x word=%x
>4 use detail
0 name detail
>0 regex/32/b ABC named=[%s]
>>&0 string/b TAIL named-next
0 string/b WRAP
>4 indirect x nested:
0 der int1=x der=[%s]
>&0 string/b TAIL der-next
MAGIC
    );
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach (["HEADxxABCTAIL\x01", "WRAPHEADxxABCTAIL\x01", "HEADABC\x01",
              "\x02\x01\x2aTAIL\x01", "HEADzzABCTAIL\x01"] as $sample) {
        var_dump($detector->buffer($sample));
    }
} finally {
    unlink($magic);
}
