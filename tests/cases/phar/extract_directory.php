<?php
// requires: Phar

$root = tempnam(sys_get_temp_dir(), 'phar-extract-');
unlink($root);
mkdir($root);
$workingDirectory = getcwd();
try {
    $archive = new PharData($root . '/input.tar');
    $archive->addFromString('selected/file.txt', 'one');
    $archive->addFromString('selected/nested/deep.txt', 'two');
    $archive->addFromString('selectedSibling/file.txt', 'three');
    $archive->addEmptyDir('explicit');
    chdir($root);

    var_dump($archive->extractTo('directory', 'selected/'));
    var_dump(file_get_contents('directory/selected/file.txt'));
    var_dump(file_get_contents('directory/selected/nested/deep.txt'));
    var_dump(is_dir('directory/selectedSibling'));

    try {
        $archive->extractTo('implied', 'selected');
    } catch (PharException $error) {
        var_dump(str_contains($error->getMessage(), 'non-existent file or directory "selected"'));
    }
    var_dump($archive->extractTo('bare', 'explicit'));
    var_dump(is_dir('bare/explicit'));
    var_dump($archive->extractTo('empty', []), is_dir('empty'));

    try {
        $archive->extractTo('partial', ['selected/nested/deep.txt', 'absent', 'selected/file.txt']);
    } catch (PharException $error) {
        var_dump(str_contains($error->getMessage(), 'non-existent file or directory "absent"'));
    }
    var_dump(is_file('partial/selected/nested/deep.txt'), is_file('partial/selected/file.txt'));

    file_put_contents('directory/selected/file.txt', 'local change');
    try {
        $archive->extractTo('directory', ['selected/file.txt']);
    } catch (PharException $error) {
        var_dump(str_contains($error->getMessage(), 'to "directory/selected/file.txt", path already exists'));
    }
    var_dump(file_get_contents('directory/selected/file.txt'));
    var_dump($archive->extractTo('directory', 'selected/file.txt', true));
    var_dump(file_get_contents('directory/selected/file.txt'));

    $zip = new PharData($root . '/input.zip');
    $zip->addFromString('data.txt', 'zip');
    $bytes = file_get_contents($root . '/input.zip');
    $header = unpack('vname_length/vextra_length', $bytes, 26);
    $permissions = unpack('vtag/vlength', $bytes, 30 + $header['name_length']);
    var_dump($header['extra_length'], $permissions['length']);
} finally {
    chdir($workingDirectory);
    $descendants = new RecursiveIteratorIterator(
        new RecursiveDirectoryIterator($root, FilesystemIterator::SKIP_DOTS),
        RecursiveIteratorIterator::CHILD_FIRST,
    );
    foreach ($descendants as $entry) {
        $entry->isDir() ? rmdir($entry->getPathname()) : unlink($entry->getPathname());
    }
    rmdir($root);
}
