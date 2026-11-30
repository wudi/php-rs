<?php
// requires: Phar

if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes,
    );
    exit(proc_close($child));
}

$root = tempnam(sys_get_temp_dir(), 'phar-rename-');
unlink($root);
mkdir($root);
try {
    foreach (['phar', 'phar.tar', 'phar.zip'] as $format) {
        $path = "$root/source.$format";
        $archive = new Phar($path);
        $archive->setStub("<?php return 'archive stub'; __HALT_COMPILER();");
        if ($format !== 'phar.zip') {
            $archive->addEmptyDir('selected');
        }
        $archive['selected/file.txt'] = "original $format";
        $archive['selected/file.txt']->setMetadata(['revision' => 1]);
        $archive['selected/target.txt'] = 'overwritten';
        $archive['selected/nested/deep.txt'] = 'nested';
        $archive['selectedSibling/untouched.txt'] = 'sibling';
        $url = 'phar://' . $path . '/';

        var_dump(include $path);
        var_dump(rename($url . 'selected/file.txt', $url . 'selected/target.txt'));
        var_dump(rename($url . 'selected/nested', $url . 'selected/branch'));
        var_dump(rename($url . 'selected', $url . 'moved'));
        var_dump(file_exists($url . 'selected/target.txt'), is_dir($url . 'moved'));
        var_dump(file_get_contents($url . 'moved/target.txt'));

        $copy = "$root/reopened.$format";
        copy($path, $copy);
        $reopened = new Phar($copy);
        var_dump($reopened['moved/target.txt']->getContent());
        var_dump($reopened['moved/target.txt']->getMetadata());
        var_dump($reopened['moved/branch/deep.txt']->getContent());
        var_dump($reopened['selectedSibling/untouched.txt']->getContent());
    }

    foreach (['tar', 'zip'] as $format) {
        $path = "$root/data.$format";
        $archive = new PharData($path);
        $archive['from.txt'] = "original $format";
        $url = 'phar://' . $path . '/';
        var_dump(@rename($url . 'from.txt', $url . 'to.txt'));
        var_dump(file_get_contents($url . 'from.txt'), file_exists($url . 'to.txt'));
    }

    foreach (['writable.phar', 'invalid-alias'] as $alias) {
        $archive = new Phar("$root/$alias.archive.phar", 0, $alias);
        $archive['from.txt'] = 'aliased';
        $url = "phar://$alias/";
        var_dump(@rename($url . 'from.txt', $url . 'to.txt'));
        var_dump(file_exists($url . 'from.txt'), file_exists($url . 'to.txt'));
    }
} finally {
    foreach (glob($root . '/*') as $path) {
        unlink($path);
    }
    rmdir($root);
}
