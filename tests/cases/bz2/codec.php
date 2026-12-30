<?php
// requires: bz2
// Compare compressed bytes and return codes, including a multi-block stream.
$binary = str_repeat(implode('', array_map('chr', range(0, 255))), 500);
foreach ([['', 4, 0], ["a\0b\n", 9, 250], [$binary, 1, 1], [$binary, 4, 30]] as [$data, $size, $work]) {
    $stream = bzcompress($data, $size, $work);
    var_dump(substr($stream, 0, 4), strlen($stream), sha1($stream));
    foreach ([false, true] as $small) {
        var_dump(bzdecompress($stream, $small) === $data);
    }
}
$encoded = bzcompress("sample\0payload");
$bad = $encoded;
$bad[10] = chr(ord($bad[10]) ^ 1);
$file = tempnam(sys_get_temp_dir(), 'bz2');
try {
    foreach (['plain', substr($encoded, 0, -5), $bad, $encoded . $encoded] as $bytes) {
        var_dump(bzdecompress($bytes));
        file_put_contents($file, $bytes);
        $handle = bzopen($file, 'r');
        var_dump(bzread($handle, 100), bzerror($handle), feof($handle));
        bzclose($handle);
    }
} finally {
    unlink($file);
}

// Each member needs a fresh decoder, even inside a single filter bucket.
foreach ([false, true] as $small) {
    $fp = fopen('php://temp', 'w+b');
    fwrite($fp, bzcompress('one') . bzcompress("two\0") . bzcompress('three'));
    rewind($fp);
    stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ, [
        'concatenated' => true, 'small' => $small
    ]);
    var_dump(stream_get_contents($fp));
    fclose($fp);
}
