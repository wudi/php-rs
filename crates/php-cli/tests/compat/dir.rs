#[test]
fn handles() {
    super::Case::new("dir/handles.php", r#"<?php
// dir.c: null handle, non-directory handle, empty path, and the last-opened
// default directory stream.
$f = fopen(__FILE__, "r");

function t($label, $fn) {
    echo $label, ": ";
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}

t("readdir file", fn() => readdir($f));
t("rewinddir file", fn() => rewinddir($f));
t("closedir file", fn() => closedir($f));
t("readdir int", fn() => readdir(1));
t("readdir null (no dir)", fn() => readdir(null));
t("scandir empty", fn() => scandir(""));
t("opendir empty", fn() => opendir(""));
t("dir empty", fn() => dir(""));
t("scandir missing", fn() => scandir(__DIR__ . "/nope"));
t("opendir missing", fn() => opendir(__DIR__ . "/nope"));
t("dir missing", fn() => dir(__DIR__ . "/nope"));
t("opendir file", fn() => opendir(__FILE__));

$d = opendir(__DIR__);
t("readdir null (dir)", fn() => readdir(null));
t("readdir null again", fn() => readdir(null));
t("rewinddir null", fn() => rewinddir(null));
t("readdir null after rewind", fn() => readdir(null));
t("closedir null", fn() => closedir(null));
t("readdir null after close", fn() => readdir(null));
t("readdir closed", fn() => readdir($d));
fclose($f);
"#)
        .with_script()
        .check(b"readdir file: TypeError: readdir(): Argument #1 ($dir_handle) must be a valid Directory resource\nrewinddir file: TypeError: rewinddir(): Argument #1 ($dir_handle) must be a valid Directory resource\nclosedir file: TypeError: closedir(): Argument #1 ($dir_handle) must be a valid Directory resource\nreaddir int: TypeError: readdir(): Argument #1 ($dir_handle) must be of type resource or null, int given\nreaddir null (no dir): \nDeprecated: readdir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 15\nTypeError: No resource supplied\nscandir empty: ValueError: scandir(): Argument #1 ($directory) must not be empty\nopendir empty: bool(false)\ndir empty: bool(false)\nscandir missing: \nWarning: scandir(@ROOT@/tests/cases/dir/nope): Failed to open directory: No such file or directory in @SCRIPT@ on line 19\n\nWarning: scandir(): (errno 2): No such file or directory in @SCRIPT@ on line 19\nbool(false)\nopendir missing: \nWarning: opendir(@ROOT@/tests/cases/dir/nope): Failed to open directory: No such file or directory in @SCRIPT@ on line 20\nbool(false)\ndir missing: \nWarning: dir(@ROOT@/tests/cases/dir/nope): Failed to open directory: No such file or directory in @SCRIPT@ on line 21\nbool(false)\nopendir file: \nWarning: opendir(@SCRIPT@): Failed to open directory: Not a directory in @SCRIPT@ on line 22\nbool(false)\nreaddir null (dir): \nDeprecated: readdir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 25\nstring(1) \".\"\nreaddir null again: \nDeprecated: readdir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 26\nstring(2) \"..\"\nrewinddir null: \nDeprecated: rewinddir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 27\nNULL\nreaddir null after rewind: \nDeprecated: readdir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 28\nstring(1) \".\"\nclosedir null: \nDeprecated: closedir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 29\nNULL\nreaddir null after close: \nDeprecated: readdir(): Passing null is deprecated, instead the last opened directory stream should be provided in @SCRIPT@ on line 30\nTypeError: No resource supplied\nreaddir closed: TypeError: readdir(): Argument #1 ($dir_handle) must be an open stream resource\n", 0);
}

#[test]
fn ids() {
    super::Case::new(
        "dir/ids.php",
        r#"<?php
// Resource ids are monotonic and every internal stream open spends one, so
// dir() must report the id a fresh fopen gets minus the opens between them.
$d = dir(__DIR__);
echo $d->handle, "\n";
echo $d->read(), "\n";
echo $d->read(), "\n";
$d->rewind();
echo $d->read(), "\n";
$f = fopen(__FILE__, "r");
echo $f, "\n";
$d->close();
echo $d->handle, "\n";
try { $d->read(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { $d->rewind(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { $d->close(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo fopen(__FILE__, "r"), "\n";
"#,
    )
    .with_script()
    .check(
        r#"Resource id #5
.
..
.
Resource id #6
Resource id #5
TypeError: Directory::read(): cannot use Directory resource after it has been closed
TypeError: Directory::rewind(): cannot use Directory resource after it has been closed
TypeError: Directory::close(): cannot use Directory resource after it has been closed
Resource id #7
"#
        .as_bytes(),
        0,
    );
}
