<?php
$root = sys_get_temp_dir() . '/php-rs-rdi-' . bin2hex(random_bytes(8));
mkdir($root);
mkdir("$root/dir");
touch("$root/file");
symlink('dir', "$root/link");
symlink('missing', "$root/broken");
try {
    $result = [];
    $iterator = new RecursiveDirectoryIterator($root, FilesystemIterator::SKIP_DOTS);
    foreach ($iterator as $entry) {
        $result[$entry->getFilename()] = [$iterator->hasChildren(), $iterator->hasChildren(true)];
    }
    // A directory entry already read by readdir keeps its type even when
    // the pathname is subsequently replaced.
    foreach ($iterator as $entry) {
        if ($entry->getFilename() === 'dir') {
            rename("$root/dir", "$root/moved");
            touch("$root/dir");
            try {
                $result['replaced-directory'] = $iterator->hasChildren();
            } finally {
                unlink("$root/dir");
                rename("$root/moved", "$root/dir");
            }
            break;
        }
    }
    ksort($result);
    var_export($result);
} finally {
    unlink("$root/broken");
    unlink("$root/link");
    unlink("$root/file");
    rmdir("$root/dir");
    rmdir($root);
}
