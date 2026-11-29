<?php
// requires: phar

class DirectoryEntryInfo extends PharFileInfo
{
    public function __construct(string $path)
    {
        var_dump(str_ends_with($path, '/'));
        parent::__construct($path);
    }
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = $directory . '/entries.zip';
try {
    $archive = new PharData($path);
    $archive->addEmptyDir('explicit');
    $archive['virtual/member.txt'] = 'nested';
    $archive['file.txt'] = 'contents';

    foreach (['explicit', 'explicit/', 'virtual', 'virtual/', 'file.txt', 'file.txt/'] as $name) {
        echo $name, "\n";
        var_dump(isset($archive[$name]));
        $entry = $archive[$name];
        var_dump($entry->isDir(), basename($entry->getPathname()));
        try {
            var_dump($entry->getContent());
        } catch (BadMethodCallException $error) {
            echo str_replace($path, '<archive>', $error->getMessage()), "\n";
        }
    }

    $archive->setInfoClass(DirectoryEntryInfo::class);
    var_dump(isset($archive['virtual']));
    var_dump(get_class($archive['virtual/']));
    $archive->setInfoClass(SplFileInfo::class);
    var_dump(isset($archive['virtual']), isset($archive['explicit']));
} finally {
    unset($archive);
    unlink($path);
    rmdir($directory);
}
