<?php
// requires: phar

$dir = sys_get_temp_dir() . '/phar-build-' . bin2hex(random_bytes(8));
mkdir($dir);
mkdir("$dir/source");
file_put_contents("$dir/source/keep.txt", 'payload');
file_put_contents("$dir/source/ignore.md", 'filtered');
chmod("$dir/source/keep.txt", 0400);

try {
    $archive = new PharData("$dir/directory.tar");
    $entries = $archive->buildFromDirectory("$dir/source", '/\.txt$/');
    var_dump(array_keys($entries), basename(reset($entries)));
    var_dump($archive['keep.txt']->getContent());
    printf("%o\n", $archive['keep.txt']->getPerms() & 0777);

    $selected = new RegexIterator(new DirectoryIterator("$dir/source"), '/^(?:\.{1,2}|keep\.txt)$/');
    var_dump(array_keys($archive->buildFromIterator($selected, "$dir/source")));

    $stream = fopen("$dir/source/keep.txt", 'rb');
    fseek($stream, 2);
    $archive = new PharData("$dir/iterator.tar");
    var_dump($archive->buildFromIterator(new ArrayIterator(['part.txt' => $stream])));
    var_dump($archive['part.txt']->getContent(), ftell($stream));
    printf("%o\n", $archive['part.txt']->getPerms() & 0777);
    fclose($stream);
} finally {
    unset($archive);
    foreach (['directory.tar', 'iterator.tar', 'source/keep.txt', 'source/ignore.md'] as $file) {
        if (is_file("$dir/$file")) {
            unlink("$dir/$file");
        }
    }
    rmdir("$dir/source");
    rmdir($dir);
}
