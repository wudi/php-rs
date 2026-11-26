<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-sort-proxies');
try {
    foreach ([0, 1, 3, 17, 65, 129] as $count) {
        $rules = '';
        for ($i = 0; $i < $count; ++$i) {
            $group = ($i * 7) % 5;
            $rules .= "0 string HEAD group-$group\n>4 byte =1 child-$i\n";
        }
        $rules .= "0 default x fallback\n!:strength +1\n";
        file_put_contents($magic, $rules);
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_CONTINUE, $magic);
            var_dump($detector === false ? false : $detector->buffer("HEAD\x01\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
