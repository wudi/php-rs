<?php
// A signed, uncompressed native PHAR containing source.php: "<?php return 1;".
$bytes = base64_decode(
    'PD9waHAgX19IQUxUX0NPTVBJTEVSKCk7ID8+DQo4AAAAAQAAABEAAAABAAAAAAAAAAAACgAAAHNvdXJjZS5waHAPAAAAaKf5ag8AAADuenCUpAEAAAAAAAA8P3BocCByZXR1cm4gMTsR3dTR97kGyWmMXeDLKfhoa924zD5tBLArFkLA/6GMjQMAAABHQk1C'
);
$temp = tempnam(sys_get_temp_dir(), 'phar-ids');
$path = $temp . '.phar';
unlink($temp);
file_put_contents($path, $bytes);
$url = 'phar://' . $path . '/source.php';
$filtered = 'php://filter/read=string.toupper/resource=' . $url;

function resource_id(): int
{
    $stream = fopen('php://memory', 'r');
    return get_resource_id($stream);
}

try {
    echo 'before: ', resource_id(), PHP_EOL;
    Phar::loadPhar($path);
    echo 'load: ', resource_id(), PHP_EOL;
    var_dump(include $url);
    echo 'include: ', resource_id(), PHP_EOL;
    var_dump(hash_file('sha256', $filtered));
    echo 'hash: ', resource_id(), PHP_EOL;

    $first = fopen($url, 'r');
    $second = fopen($url, 'r');
    echo 'two streams: ', get_resource_id($first), ' ', get_resource_id($second), PHP_EOL;
    fclose($first);
    fclose($second);
    echo 'closed: ', resource_id(), PHP_EOL;
} finally {
    unlink($path);
}
