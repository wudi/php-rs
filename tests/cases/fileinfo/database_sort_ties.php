<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-sort-ties');
try {
    foreach ([3, 17, 33] as $count) {
        $rules = '';
        for ($i = 0; $i < $count; ++$i) {
            $rules .= "0 string HEAD same\n>4 byte =1 child-$i\n";
        }
        file_put_contents($magic, $rules);
        $detector = new finfo(FILEINFO_CONTINUE, $magic);
        var_dump($detector->buffer("HEAD\x01\0"));
    }
} finally {
    unlink($magic);
}
