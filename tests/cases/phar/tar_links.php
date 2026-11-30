<?php
// requires: phar

function ustar_header(string $name, int $size, string $type, string $link = '', int $mode = 0644): string
{
    $hdr = str_pad($name, 100, "\0");
    $hdr .= sprintf("%07o\0", $mode);
    $hdr .= sprintf("%07o\0", 0); // uid
    $hdr .= sprintf("%07o\0", 0); // gid
    $hdr .= sprintf("%011o\0", $size);
    $hdr .= sprintf("%011o\0", time());
    $hdr .= str_repeat(' ', 8); // checksum placeholder
    $hdr .= $type;
    $hdr .= str_pad($link, 100, "\0");
    $hdr .= "ustar\0" . "00";
    $hdr .= str_repeat("\0", 32 + 32 + 8 + 8); // uname/gname/dev
    $hdr .= str_repeat("\0", 155); // prefix
    $hdr = str_pad($hdr, 512, "\0");
    $sum = 0;
    for ($i = 0; $i < 512; $i++) {
        $sum += ord($hdr[$i]);
    }
    $chk = sprintf("%06o\0 ", $sum);
    return substr($hdr, 0, 148) . $chk . substr($hdr, 156);
}

function ustar_file(string $name, string $content, int $mode = 0644): string
{
    $body = $content . str_repeat("\0", (512 - (strlen($content) % 512)) % 512);
    return ustar_header($name, strlen($content), '0', '', $mode) . $body;
}

$dir = sys_get_temp_dir() . '/phar-tar-links-' . bin2hex(random_bytes(4));
mkdir($dir);
$path = "$dir/links.tar";

$tar = ustar_header('testit/', 0, '5', '', 0755);
$tar .= ustar_file('testit/hard', "hi\n");
$tar .= ustar_header('testit/file', 0, '1', 'testit/hard'); // hard link
$tar .= ustar_header('testit/link', 0, '2', 'file', 0777); // relative symlink
$tar .= str_repeat("\0", 1024);
file_put_contents($path, $tar);

try {
    $p = new PharData($path);
    var_dump($p['testit/link']->getContent());
    var_dump($p['testit/hard']->getContent());
    var_dump($p['testit/file']->getContent());
    $p['testit/link'] = 'overwriting';
    var_dump($p['testit/link']->getContent());

    // Hard link to a missing target must fail to open.
    $bad = "$dir/bad.tar";
    file_put_contents(
        $bad,
        ustar_header('hardlink', 0, '1', 'internal/file.txt') . str_repeat("\0", 1024)
    );
    try {
        new PharData($bad);
        echo "opened bad\n";
    } catch (Exception $e) {
        echo (str_contains($e->getMessage(), 'hard link to non-existent file') ? "bad-link-ok\n" : $e->getMessage() . "\n");
    }
} finally {
    unset($p);
    foreach ([$path, "$dir/bad.tar"] as $f) {
        if (is_file($f)) {
            unlink($f);
        }
    }
    rmdir($dir);
}
