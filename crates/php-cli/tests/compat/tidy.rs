#[cfg(feature = "ext-tidy")]
#[test]
fn html_cleanup() {
    super::Case::new("tidy/html_cleanup.php", r#"<?php
// requires: tidy
// Clean an imported article before reading its structure and rendering it.
$dir = sys_get_temp_dir() . '/php-rs-tidy-' . bin2hex(random_bytes(8));
mkdir($dir);
$file = $dir . '/article.html';
try {
    file_put_contents($file, '<title>Migration</title><body><h1>Imported</h1><p class=note>A <b>bold</b> note.');
    $tidy = new tidy($file, ['wrap' => 0, 'newline' => 'LF'], 'utf8');
    var_dump($tidy->cleanRepair(), $tidy->diagnose(), $tidy->getOpt('wrap'));
    $body = $tidy->body();
    $note = $body->child[0]->getNextSibling();
    var_dump($note->name, $note->attribute, $note->getParent()->name);
    echo tidy_get_output($tidy);
    $tidy->parseString('<p>Replacement</p>');
    try {
        $note->getParent();
    } catch (Error $error) {
        echo $error->getMessage(), PHP_EOL;
    }
} finally {
    unlink($file);
    rmdir($dir);
}
"#)
        .check(r#"bool(true)
bool(true)
int(2147483647)
string(1) "p"
array(1) {
  ["class"]=>
  string(4) "note"
}
string(4) "body"
<!DOCTYPE html>
<html>
<head>
<title>Migration</title>
</head>
<body>
<h1>Imported</h1>
<p class="note">A <b>bold</b> note.</p>
</body>
</html>tidyNode object is no longer valid after its document was reparsed
"#.as_bytes(), 0);
}
