#[test]
fn build_from_sources() {
    super::Case::new("phar/build_from_sources.php", r#"<?php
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
"#)
        .check(r#"array(1) {
  [0]=>
  string(8) "keep.txt"
}
string(8) "keep.txt"
string(7) "payload"
400
array(1) {
  [0]=>
  string(8) "keep.txt"
}
array(1) {
  ["part.txt"]=>
  string(8) "[stream]"
}
string(5) "yload"
int(7)
400
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zlib")]
#[test]
fn decompress_extension() {
    super::Case::new(
        "phar/decompress_extension.php",
        r#"<?php
// requires: phar zlib

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    $archive = new PharData("$directory/archive.tar");
    $archive['item.txt'] = 'payload';
    $compressed = $archive->compress(Phar::GZ, 'copy.tar.gz');
    $uncompressed = $compressed->decompress('output.tar');
    var_dump(basename($compressed->getPath()), basename($uncompressed->getPath()));
    var_dump($uncompressed->isCompressed(), $uncompressed['item.txt']->getContent());

    $zip = new PharData("$directory/archive.zip");
    $zip['item.txt'] = 'payload';
    try {
        $zip->decompress();
    } catch (UnexpectedValueException $error) {
        echo $error->getMessage(), "\n";
    }
} finally {
    unset($archive, $compressed, $uncompressed, $zip);
    foreach (glob("$directory/*") as $path) {
        unlink($path);
    }
    rmdir($directory);
}
"#,
    )
    .check(
        r#"string(19) "archive.copy.tar.gz"
string(23) "archive.copy.output.tar"
bool(false)
string(7) "payload"
Cannot decompress zip-based archives with whole-archive compression
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn directory_entry_lookup() {
    super::Case::new(
        "phar/directory_entry_lookup.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"explicit
bool(true)
bool(true)
string(8) "explicit"
phar error: Cannot retrieve contents, "explicit" in phar "<archive>" is a directory
explicit/
bool(false)
bool(true)
string(8) "explicit"
phar error: Cannot retrieve contents, "explicit" in phar "<archive>" is a directory
virtual
bool(true)
bool(true)
string(7) "virtual"
phar error: Cannot retrieve contents, "virtual" in phar "<archive>" is a directory
virtual/
bool(false)
bool(true)
string(7) "virtual"
phar error: Cannot retrieve contents, "virtual" in phar "<archive>" is a directory
file.txt
bool(true)
bool(false)
string(8) "file.txt"
string(8) "contents"
file.txt/
bool(false)
bool(false)
string(8) "file.txt"
string(8) "contents"
bool(true)
bool(true)
string(18) "DirectoryEntryInfo"
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn directory_wrapper_errors() {
    super::Case::new("phar/directory_wrapper_errors.php", r#"<?php
// requires: phar

if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes
    );
    exit(proc_close($child));
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$broken = "$directory/broken.phar";
$archivePath = "$directory/valid.phar";
$absent = "$directory/missing.phar";
set_error_handler(static function (int $severity, string $message) use ($directory): bool {
    echo str_replace($directory, '<directory>', $message), "\n";
    return true;
});
try {
    $stub = '<?php __HALT_COMPILER();';
    file_put_contents($broken, $stub);
    var_dump(mkdir("phar://$broken/subdir"), file_get_contents($broken) === $stub);

    $archive = new Phar($archivePath);
    $archive['file.txt'] = 'file';
    $archive['group/member.txt'] = 'member';
    $archive->addEmptyDir('empty');
    $archive->addEmptyDir('empty/');
    $archive->addEmptyDir('/leading');
    var_dump(isset($archive['empty']), isset($archive['leading']));
    $url = "phar://$archivePath";
    var_dump(rmdir("$url/file.txt"), file_get_contents("$url/file.txt"));
    var_dump(rmdir("$url/group"), file_get_contents("$url/group/member.txt"));
    var_dump(rmdir("$url/absent"), rmdir("$url/"));
    var_dump(rmdir("phar://$absent/subdir"), file_exists($absent));
    var_dump(rmdir("$url/empty"), file_exists("$url/empty"));
} finally {
    restore_error_handler();
    unset($archive);
    foreach ([$broken, $archivePath, $absent] as $path) {
        if (file_exists($path)) {
            unlink($path);
        }
    }
    rmdir($directory);
}
"#)
        .with_script()
        .check(r#"mkdir(): internal corruption of phar "<directory>/broken.phar" (truncated manifest at stub end)
bool(false)
bool(true)
bool(true)
bool(true)
rmdir(): phar error: cannot remove directory "file.txt" in phar "<directory>/valid.phar", phar error: path "file.txt" exists and is a not a directory
bool(false)
string(4) "file"
rmdir(): phar error: Directory not empty
bool(false)
string(6) "member"
rmdir(): phar error: cannot remove directory "absent" in phar "<directory>/valid.phar", directory does not exist
rmdir(): phar error: cannot remove directory "" in phar "<directory>/valid.phar", directory does not exist
bool(false)
bool(false)
rmdir(): phar error: cannot remove directory "subdir" in phar "<directory>/missing.phar", directory does not exist
bool(false)
bool(false)
bool(true)
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn entry_attributes() {
    super::Case::new("phar/entry_attributes.php", r#"<?php
// requires: phar

if (($argv[1] ?? '') === 'reopen') {
    $archive = new PharData($argv[2]);
    var_dump(basename($archive->getAlias()));
    foreach (['string.txt', 'kept.txt', 'partial.txt'] as $name) {
        $entry = $archive[$name];
        printf("%s %o\n", $name, $entry->getPerms() & 0777);
        var_dump($entry->getContent(), $entry->getMetadata());
    }
    exit;
}

$dir = sys_get_temp_dir() . '/phar-attributes-' . bin2hex(random_bytes(8));
mkdir($dir);
$source = "$dir/source.txt";
$path = "$dir/attributes.tar";
file_put_contents($source, 'payload');
chmod($source, 0400);
$oldMask = umask(0027);

try {
    $archive = new PharData($path);
    var_dump($archive->getAlias());
    $archive->addFromString('string.txt', 'old');
    $archive['string.txt']->setMetadata(['keep' => true]);
    $archive['string.txt']->chmod(0400);
    $archive->addFromString('string.txt', 'new');
    $archive->addFile($source, 'kept.txt');

    $stream = fopen($source, 'rb');
    fseek($stream, 2);
    $archive['partial.txt'] = $stream;
    fclose($stream);

    $archive->addEmptyDir('folder');
    try {
        $archive->addFromString('folder', 'file');
    } catch (BadMethodCallException $error) {
        echo str_replace($archive->getPath(), 'attributes.tar', $error->getMessage()), "\n";
    }

    $process = proc_open([PHP_BINARY, '-n', __FILE__, 'reopen', $path],
        [1 => STDOUT, 2 => STDERR], $pipes);
    var_dump(proc_close($process));
} finally {
    umask($oldMask);
    unset($archive);
    if (is_file($path)) {
        unlink($path);
    }
    unlink($source);
    rmdir($dir);
}
"#)
        .with_script()
        .check(r#"NULL
Entry folder does not exist and cannot be created: phar error: unable to add new entry "folder" to phar "attributes.tar"
string(14) "attributes.tar"
string.txt 640
string(3) "new"
array(1) {
  ["keep"]=>
  bool(true)
}
kept.txt 400
string(7) "payload"
NULL
partial.txt 400
string(5) "yload"
NULL
int(0)
"#.as_bytes(), 0);
}

#[test]
fn extract_directory() {
    super::Case::new("phar/extract_directory.php", r#"<?php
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
"#)
        .check(r#"bool(true)
string(3) "one"
string(3) "two"
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
string(12) "local change"
bool(true)
string(3) "one"
int(18)
int(14)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zlib")]
#[test]
fn fileinfo_entry_state() {
    super::Case::new(
        "phar/fileinfo_entry_state.php",
        r#"<?php
// requires: phar zlib

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/entries.zip";
$base = "phar://$path";
try {
    $archive = new PharData($path);
    $archive['virtual/file.txt'] = 'payload';
    $archive->addEmptyDir('explicit');

    $file = new PharFileInfo("$base/virtual/file.txt");
    var_dump($file->isCRCChecked(), $file->getCRC32() === crc32('payload'));
    var_dump($file->compress(Phar::GZ), $file->isCompressed(Phar::GZ));
    var_dump($file->getContent(), $file->decompress(), $file->isCompressed());
    foreach (['virtual', 'explicit'] as $name) {
        $info = new PharFileInfo("$base/$name");
        try {
            $info->getCRC32();
        } catch (BadMethodCallException $error) {
            echo $error->getMessage(), "\n";
        }
    }

    $virtual = $archive['virtual'];
    foreach (['setMetadata', 'delMetadata'] as $method) {
        try {
            $virtual->$method(...($method === 'setMetadata' ? ['ignored'] : []));
        } catch (BadMethodCallException $error) {
            echo $error->getMessage(), "\n";
        }
    }
    $explicit = $archive['explicit'];
    $explicit->setMetadata(['state' => 'stored']);
    var_dump($explicit->hasMetadata(), $explicit->getMetadata());
    var_dump($explicit->delMetadata(), $explicit->hasMetadata(), $explicit->delMetadata());

    try {
        new PharFileInfo("$base/missing");
    } catch (RuntimeException $error) {
        echo str_replace($path, '<archive>', $error->getMessage()), "\n";
    }
} finally {
    unset($archive);
    unlink($path);
    rmdir($directory);
}
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
string(7) "payload"
bool(true)
bool(false)
Phar entry is a directory, does not have a CRC
Phar entry is a directory, does not have a CRC
Phar entry is a temporary directory (not an actual entry in the archive), cannot set metadata
Phar entry is a temporary directory (not an actual entry in the archive), cannot delete metadata
bool(true)
array(1) {
  ["state"]=>
  string(6) "stored"
}
bool(true)
bool(false)
bool(true)
Cannot access phar file entry '/missing' in archive '<archive>'
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn halt_marker_scan() {
    super::Case::new(
        "phar/halt_marker_scan.php",
        r#"<?php
// requires: phar

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/archive.phar";
try {
    $marker = '__halt_compiler();';
    $cases = [
        '',
        'blah',
        str_repeat('a', 18),
        str_repeat('a', 1024),
        str_repeat('a', 1041),
        str_repeat('a', 1042),
        str_repeat('a', 1023) . $marker,
        str_repeat('a', 1023) . $marker . 'z',
        str_repeat('a', 1024) . $marker,
    ];
    foreach ($cases as $source) {
        file_put_contents($path, $source);
        try {
            new Phar($path);
        } catch (UnexpectedValueException $error) {
            echo str_replace($path, '<archive>', $error->getMessage()), "\n";
        }
    }
} finally {
    unlink($path);
    rmdir($directory);
}
"#,
    )
    .with_script()
    .check(
        r#"internal corruption of phar "<archive>" (truncated entry)
internal corruption of phar "<archive>" (truncated entry)
internal corruption of phar "<archive>" (__HALT_COMPILER(); not found)
internal corruption of phar "<archive>" (truncated entry)
internal corruption of phar "<archive>" (truncated entry)
internal corruption of phar "<archive>" (__HALT_COMPILER(); not found)
internal corruption of phar "<archive>" (truncated entry)
internal corruption of phar "<archive>" (truncated manifest at stub end)
internal corruption of phar "<archive>" (truncated manifest at stub end)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn intercept_file_funcs() {
    super::Case::new(
        "phar/intercept_file_funcs.php",
        r#"<?php
// requires: phar

$folder = sys_get_temp_dir() . '/phar-intercept-' . bin2hex(random_bytes(8));
mkdir($folder);
$originalDirectory = getcwd();
chdir($folder);
$archivePath = "$folder/archive.tar";
file_put_contents('outside.txt', "host fallback\n");

try {
    $archive = new PharData($archivePath);
    $archive['shared.txt'] = "archive root\n";
    $archive['docs/shared.txt'] = "archive nested\n";
    $archive['docs/list/a.txt'] = 'a';
    $archive['extras/include.txt'] = "include path\n";
    $archive['docs/run.php'] = <<<'PHP'
<?php
Phar::interceptFileFuncs();
echo file_get_contents('shared.txt');
echo file_get_contents('./shared.txt');
echo file_get_contents('shared.txt', true);
set_include_path('phar://' . $archivePath . '/extras');
echo file_get_contents('include.txt', true);
$stream = fopen('include.txt', 'rb', true);
echo fgets($stream);
fclose($stream);
var_dump(readfile('include.txt', true));
echo file_get_contents('outside.txt');
$stream = fopen('./shared.txt', 'rb');
echo fgets($stream);
fclose($stream);
var_dump(readfile('shared.txt'));
$directory = opendir('./list');
var_dump(readdir($directory), readdir($directory));
closedir($directory);
var_dump(filesize('./shared.txt'), lstat('shared.txt')['size'], filetype('./list'));
var_dump(file_exists('outside.txt'), is_file('./shared.txt'), is_dir('./list'));
PHP;
    include 'phar://' . $archivePath . '/docs/run.php';
    var_dump(file_exists('outside.txt'));
} finally {
    chdir($originalDirectory);
    unset($archive);
    unlink("$folder/outside.txt");
    if (is_file($archivePath)) {
        unlink($archivePath);
    }
    rmdir($folder);
}
"#,
    )
    .check(
        r#"archive root
archive nested
archive root
include path
include path
include path
int(13)
host fallback
archive nested
archive root
int(13)
string(5) "a.txt"
bool(false)
int(15)
int(13)
string(3) "dir"
bool(false)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mount() {
    super::Case::new("phar/mount.php", r#"<?php
// requires: Phar

if (($argv[1] ?? null) === 'check') {
    var_dump(file_exists('phar://' . $argv[2] . '/mounted.txt'));
    var_dump(file_exists('phar://' . $argv[2] . '/moved-parent/mounted-dir/one.txt'));
    exit;
}
if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes,
    );
    exit(proc_close($child));
}

$root = tempnam(sys_get_temp_dir(), 'phar-mount-');
unlink($root);
mkdir($root);
$localFile = "$root/local.txt";
$localDir = "$root/local-dir";
mkdir($localDir);
file_put_contents($localFile, 'external file');
file_put_contents("$localDir/one.txt", 'one');
file_put_contents("$localDir/two.txt", 'two');
$archivePath = "$root/mounted.phar";
$stub = '<?php Phar::mount("mounted.txt", ' . var_export($localFile, true) . '); Phar::mount("parent/mounted-dir", ' . var_export($localDir, true) . '); __HALT_COMPILER();';

try {
    $archive = new Phar($archivePath, 0, 'mounted');
    $archive->setStub($stub);
    $archive['seed.txt'] = 'seed';
    $archive->addEmptyDir('parent');
    unset($archive);

    var_dump(include $archivePath);
    $url = 'phar://' . $archivePath . '/';
    var_dump(file_exists($url . 'mounted.txt'), file_get_contents($url . 'mounted.txt'));
    $archive = new Phar($archivePath);
    var_dump(isset($archive['mounted.txt']), $archive['mounted.txt']->getContent());
    Phar::mount($url . 'second.txt', $url . 'mounted.txt');
    var_dump(file_get_contents($url . 'second.txt'), filemtime($url . 'second.txt'));
    Phar::mount($url . 'from-archive.txt', $url . 'seed.txt');
    var_dump(file_get_contents($url . 'from-archive.txt'));
    var_dump(file_exists($url . 'parent/mounted-dir/one.txt'));
    var_dump(scandir($url . 'parent/mounted-dir'));
    var_dump(rename($url . 'parent', $url . 'moved-parent'));
    var_dump(file_exists($url . 'moved-parent/mounted-dir/one.txt'), file_exists($url . 'parent/mounted-dir/one.txt'));

    $child = proc_open(
        [PHP_BINARY, '-n', __FILE__, 'check', $archivePath],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes,
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($child));
} finally {
    foreach (glob($root . '/*') as $path) {
        if (is_dir($path)) {
            foreach (glob($path . '/*') as $child) {
                unlink($child);
            }
            rmdir($path);
        } else {
            unlink($path);
        }
    }
    rmdir($root);
}
"#)
        .with_script()
        .check(r#"int(1)
bool(true)
string(13) "external file"
bool(true)
string(13) "external file"
string(13) "external file"
int(0)
string(4) "seed"
bool(true)
array(4) {
  [0]=>
  string(1) "."
  [1]=>
  string(2) ".."
  [2]=>
  string(7) "one.txt"
  [3]=>
  string(7) "two.txt"
}
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
int(0)
"#.as_bytes(), 0);
}

#[test]
fn rename() {
    super::Case::new(
        "phar/rename.php",
        r#"<?php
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
"#,
    )
    .with_script()
    .check(
        r#"string(12) "archive stub"
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
string(13) "original phar"
string(13) "original phar"
array(1) {
  ["revision"]=>
  int(1)
}
string(6) "nested"
string(7) "sibling"
string(12) "archive stub"
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
string(17) "original phar.tar"
string(17) "original phar.tar"
array(1) {
  ["revision"]=>
  int(1)
}
string(6) "nested"
string(7) "sibling"
string(12) "archive stub"
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
string(17) "original phar.zip"
string(17) "original phar.zip"
array(1) {
  ["revision"]=>
  int(1)
}
string(6) "nested"
string(7) "sibling"
bool(false)
string(12) "original tar"
bool(false)
bool(false)
string(12) "original zip"
bool(false)
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn resource_ids() {
    super::Case::new("phar/resource_ids.php", r#"<?php
// A signed, uncompressed native PHAR containing source.php: "<?php return 1;".
$bytes = base64_decode(
    'PD9waHAgX19IQUxUX0NPTVBJTEVSKCk7ID8+DQo4AAAAAQAAABEAAAABAAAAAAAAAAAACgAAAHNvdXJjZS5waHAPAAAAaKf5ag8AAADuenCUpAEAAAAAAAA8P3BocCByZXR1cm4gMTsR3dTR97kGyWmMXeDLKfhoa924zD5tBLArFkLA/6GMjQMAAABHQk1C'
);
// A second valid PHAR with the same layout, but source.php returns 2.
$replacementBytes = base64_decode(
    'PD9waHAgX19IQUxUX0NPTVBJTEVSKCk7ID8+DQo4AAAAAQAAABEAAAABAAAAAAAAAAAACgAAAHNvdXJjZS5waHAPAAAAP6n5ag8AAAAtKV2/pAEAAAAAAAA8P3BocCByZXR1cm4gMjv38dYigsCzgzsOifDyH3GxN7lUeXYxIa9lAsocwGlySAMAAABHQk1C'
);
$temp = tempnam(sys_get_temp_dir(), 'phar-ids');
$path = $temp . '.phar';
$replacement = $temp . '.replacement.phar';
unlink($temp);
file_put_contents($path, $bytes);
file_put_contents($replacement, $replacementBytes);
touch($path, 1000000);
touch($replacement, 1000000);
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
    // The already-open archive supplies the include; the next read reopens
    // the path after that temporary entry stream closes.
    rename($replacement, $path);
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
    if (file_exists($replacement)) {
        unlink($replacement);
    }
    unlink($path);
}
"#)
        .check(r#"before: 7
load: 9
int(1)
include: 11
string(64) "6146429f90f346dec6f448ec192b85ec021369dc39d65a2d92347c853daed742"
hash: 14
two streams: 16 17
closed: 18
"#.as_bytes(), 0);
}

#[test]
fn seek() {
    super::Case::new(
        "phar/seek.php",
        r#"<?php
// requires: Phar
$temp = tempnam(sys_get_temp_dir(), 'phar-seek-');
unlink($temp);
$path = $temp . '.tar';
try {
    $archive = new PharData($path);
    $archive->addFromString('numbers', '0123456789');
    $stream = fopen('phar://' . $path . '/numbers', 'rb');
    var_dump(fread($stream, 3), ftell($stream));
    var_dump(fseek($stream, -11, SEEK_END), ftell($stream), fread($stream, 2));
    var_dump(fseek($stream, PHP_INT_MAX, SEEK_END), ftell($stream), fread($stream, 1));
    var_dump(fseek($stream, -2, SEEK_END), ftell($stream), fread($stream, 2));
    fclose($stream);
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"string(3) "012"
int(3)
int(-1)
int(3)
string(0) ""
int(-1)
int(3)
string(0) ""
int(0)
int(8)
string(2) "89"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn tar_entry_checksum() {
    super::Case::new("phar/tar_entry_checksum.php", r#"<?php
// requires: phar

if (isset($argv[1])) {
    $archive = new PharData($argv[1]);
    $entry = $archive['file.txt'];
    var_dump($entry->isCRCChecked(), $entry->getCRC32(), $entry->getContent());
    exit;
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/archive.tar";
try {
    $archive = new PharData($path);
    $archive['file.txt'] = 'payload';
    $entry = $archive['file.txt'];

    $header = substr(file_get_contents($path), 0, 512);
    $field = substr($header, 148, 8);
    $checksum = array_sum(unpack('C*', substr_replace($header, str_repeat(' ', 8), 148, 8)));
    var_dump($entry->isCRCChecked(), $entry->getCRC32() === $checksum);
    var_dump(octdec(rtrim($field, " \0")) === $checksum, $field[7] === ' ');
    var_dump(substr($header, 108, 16) === str_repeat("\0", 16));

    $child = proc_open(
        [PHP_BINARY, '-n', __FILE__, $path],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($child));
} finally {
    unset($archive);
    unlink($path);
    rmdir($directory);
}
"#)
        .with_script()
        .check(b"bool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\nint(0)\nstring(7) \"payload\"\nint(0)\n", 0);
}

#[test]
fn tar_links() {
    super::Case::new("phar/tar_links.php", r#"<?php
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
"#)
        .check(b"string(3) \"hi\n\"\nstring(3) \"hi\n\"\nstring(3) \"hi\n\"\nstring(11) \"overwriting\"\nbad-link-ok\n", 0);
}

#[test]
fn truncated_manifest_diagnostics() {
    super::Case::new(
        "phar/truncated_manifest_diagnostics.php",
        r#"<?php
// requires: phar

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    foreach (['', '1', '12', '123', ' ?>', " ?>\r", " ?>\n"] as $i => $suffix) {
        $path = "$directory/archive-$i.phar";
        $source = '<?php __HALT_COMPILER();' . $suffix;
        file_put_contents($path, $source);
        try {
            new Phar($path);
        } catch (UnexpectedValueException $error) {
            echo str_replace($path, '<archive>', $error->getMessage()), "\n";
        } finally {
            var_dump(file_get_contents($path) === $source);
            unlink($path);
        }
    }
} finally {
    rmdir($directory);
}
"#,
    )
    .with_script()
    .check(
        r#"internal corruption of phar "<archive>" (truncated manifest at stub end)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at stub end)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at stub end)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at manifest length)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at stub end)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at stub end)
bool(true)
internal corruption of phar "<archive>" (truncated manifest at manifest length)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn web_controller() {
    super::Case::new("phar/web_controller.php", r#"<?php
// requires: phar

if (($argv[1] ?? '') === 'build') {
    $archive = new Phar($argv[2]);
    $archive['pages/index.php'] = '<?php include "heading.php"; echo $_SERVER["SCRIPT_NAME"];';
    $archive['pages/heading.php'] = '<?php echo "heading|";';
    $archive['root.php'] = '<?php include "root-heading.php";';
    $archive['root-heading.php'] = '<?php echo "root heading";';
    $archive->setStub('<?php
$_SERVER["SCRIPT_NAME"] ?? null;
Phar::mungServer(["SCRIPT_NAME"]);
Phar::webPhar("web-fixture", "pages/index.php", rewrite: function ($path) {
    if (PHP_SAPI === "cli") {
        echo "rewrite callback";
    }
    return $path;
});
echo basename(Phar::running(false) ?: $_SERVER["SCRIPT_NAME"]), "|";
echo file_exists("phar://web-fixture/pages/index.php") ? "registered\n" : "missing\n";
__HALT_COMPILER();');
    exit;
}

$variable = 'SCRIPT_NAME';
foreach ([[], [123], [&$variable], ['unknown'], array_fill(0, 5, 'SCRIPT_NAME')] as $variables) {
    try {
        var_dump(Phar::mungServer($variables));
    } catch (PharException $error) {
        echo $error->getMessage(), "\n";
    }
}
try {
    Phar::webPhar();
} catch (PharException $error) {
    echo $error->getMessage(), "\n";
}
$directory = sys_get_temp_dir() . '/phar-web-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/app.phar.php";
try {
    $output = [1 => STDOUT, 2 => STDERR];
    $process = proc_open([PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'build', $path], $output, $pipes);
    var_dump(proc_close($process));
    $process = proc_open([PHP_BINARY, '-n', $path], $output, $pipes);
    var_dump(proc_close($process));

    $listener = stream_socket_server('tcp://127.0.0.1:0', $errno, $error);
    $address = stream_socket_get_name($listener, false);
    fclose($listener);
    $log = "$directory/server.log";
    $server = proc_open([PHP_BINARY, '-n', '-S', $address, '-t', $directory],
        [1 => ['file', $log, 'a'], 2 => ['file', $log, 'a']], $pipes);
    try {
        foreach (['/app.phar.php', '/app.phar.php/pages/index.php', '/app.phar.php/root.php'] as $uri) {
            for ($attempt = 0; $attempt < 80; $attempt++) {
                $socket = @stream_socket_client("tcp://$address", $errno, $error, 0.1);
                if ($socket !== false) {
                    break;
                }
                usleep(25000);
            }
            if ($socket === false) {
                throw new RuntimeException('Unable to connect to the local PHP server');
            }
            stream_set_timeout($socket, 5);
            fwrite($socket, "GET $uri HTTP/1.0\r\nHost: localhost\r\n\r\n");
            [$headers, $body] = explode("\r\n\r\n", stream_get_contents($socket), 2);
            fclose($socket);
            foreach (explode("\r\n", $headers) as $header) {
                if (preg_match('/^(HTTP\/|Location:)/i', $header)) {
                    echo $header, "\n";
                }
            }
            echo $body, "\n";
        }
    } finally {
        proc_terminate($server);
        proc_close($server);
        unlink($log);
    }
} finally {
    if (is_file($path)) {
        unlink($path);
    }
    rmdir($directory);
}
"#)
        .with_script()
        .check(r#"No values passed to Phar::mungServer(), expecting an array of any of these strings: PHP_SELF, REQUEST_URI, SCRIPT_FILENAME, SCRIPT_NAME
Non-string value passed to Phar::mungServer(), expecting an array of any of these strings: PHP_SELF, REQUEST_URI, SCRIPT_FILENAME, SCRIPT_NAME
Non-string value passed to Phar::mungServer(), expecting an array of any of these strings: PHP_SELF, REQUEST_URI, SCRIPT_FILENAME, SCRIPT_NAME
NULL
Too many values passed to Phar::mungServer(), expecting an array of any of these strings: PHP_SELF, REQUEST_URI, SCRIPT_FILENAME, SCRIPT_NAME
__HALT_COMPILER(); must be declared in a phar
int(0)
app.phar.php|registered
int(0)
HTTP/1.1 301 Moved Permanently
Location: /app.phar.php/pages/index.php

HTTP/1.0 200 OK
heading|/pages/index.php
HTTP/1.0 200 OK
root heading
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-bz2", feature = "ext-zlib"))]
#[test]
fn whole_archive_compression() {
    super::Case::new("phar/whole_archive_compression.php", r#"<?php
// requires: phar zlib bz2

if (($argv[1] ?? '') === 'reopen') {
    $archive = $argv[2] === 'tar' ? new PharData($argv[3]) : new Phar($argv[3]);
    var_dump($archive->isCompressed(), $archive['changed']->getContent(), $archive['unchanged']->getContent());
    exit;
}

if (($argv[1] ?? '') === 'update') {
    [, , $format, $target, $method] = $argv;
    $compressed = $format === 'tar' ? new PharData($target) : new Phar($target);
    $compressed->startBuffering();
    $compressed['changed'] = 'after buffering';
    $compressed['added'] = 'new entry';
    $compressed->stopBuffering();
    if ($format === 'phar') {
        $stream = fopen("phar://$target/changed", 'r+');
        var_dump(fwrite($stream, 'updated payload'), fflush($stream));
        fclose($stream);
        $compressed->setStub('<?php echo "custom"; __HALT_COMPILER();');
        var_dump(str_contains($compressed->getStub(), 'echo "custom";'));
    }
    var_dump($compressed->isCompressed() === (int) $method);
    var_dump($compressed['added']->getContent());
    exit;
}

function runChild(array $arguments): void
{
    $process = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, ...$arguments],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    $status = proc_close($process);
    if ($status !== 0) {
        exit($status);
    }
}

if (!isset($argv[1])) {
    runChild(['write']);
    exit;
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    foreach (['phar', 'tar'] as $format) {
        $path = "$directory/archive.$format";
        $archive = $format === 'tar' ? new PharData($path) : new Phar($path);
        $archive['changed'] = 'before';
        $archive['unchanged'] = 'keep this payload';

        foreach ([Phar::GZ => "\x1f\x8b\x08", Phar::BZ2 => 'BZh'] as $method => $magic) {
            $compressed = $archive->compress($method);
            $target = $compressed->getPath();
            var_dump($compressed->isCompressed() === $method);

            runChild(['update', $format, $target, (string) $method]);
            var_dump(str_starts_with(file_get_contents($target), $magic));
            runChild(['reopen', $format, $target]);
        }
    }
} finally {
    unset($archive, $compressed);
    foreach (glob("$directory/*") as $path) {
        unlink($path);
    }
    rmdir($directory);
}
"#)
        .with_script()
        .check(r#"bool(true)
int(15)
bool(true)
bool(true)
bool(true)
string(9) "new entry"
bool(true)
int(4096)
string(15) "updated payload"
string(17) "keep this payload"
bool(true)
int(15)
bool(true)
bool(true)
bool(true)
string(9) "new entry"
bool(true)
int(8192)
string(15) "updated payload"
string(17) "keep this payload"
bool(true)
bool(true)
string(9) "new entry"
bool(true)
int(4096)
string(15) "after buffering"
string(17) "keep this payload"
bool(true)
bool(true)
string(9) "new entry"
bool(true)
int(8192)
string(15) "after buffering"
string(17) "keep this payload"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zlib")]
#[test]
fn wrapper_write() {
    super::Case::new(
        "phar/wrapper_write.php",
        r#"<?php
// requires: phar zlib

if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes,
    );
    exit(proc_close($child));
}

$dir = sys_get_temp_dir() . '/phar-write-' . bin2hex(random_bytes(8));
mkdir($dir);
$path = "$dir/archive.phar";
$url = "phar://$path/item.txt";
try {
    $context = stream_context_create(['phar' => [
        'compress' => Phar::GZ,
        'metadata' => ['revision' => 1],
    ]]);
    $writer = fopen($url, 'w+', false, $context);
    fwrite($writer, 'original');
    fclose($writer);

    $archive = new Phar($path);
    var_dump($archive['item.txt']->isCompressed(Phar::GZ), $archive['item.txt']->getMetadata());
    $reader = fopen($url, 'r');
    var_dump(@fopen($url, 'w') === false, @unlink($url) === false);
    var_dump(stream_get_contents($reader));

    $append = new SplFileObject($url, 'rb+');
    $append->fseek(0, SEEK_END);
    var_dump($append->fwrite(' updated'));
    unset($append);
    var_dump(file_get_contents($url));
    fclose($reader);

    $writer = fopen($url, 'w+');
    var_dump(fstat($writer)['size'], stream_get_contents($writer));
    fclose($writer);
    var_dump(file_get_contents($url));

    $writer = fopen("phar://$path/empty.txt", 'w');
    fclose($writer);
    var_dump(file_get_contents("phar://$path/empty.txt"));
} finally {
    unset($archive);
    if (is_file($path)) {
        unlink($path);
    }
    rmdir($dir);
}
"#,
    )
    .with_script()
    .check(
        r#"bool(true)
array(1) {
  ["revision"]=>
  int(1)
}
bool(true)
bool(true)
string(8) "original"
int(8)
string(16) "original updated"
int(0)
string(0) ""
string(0) ""
string(0) ""
"#
        .as_bytes(),
        0,
    );
}
