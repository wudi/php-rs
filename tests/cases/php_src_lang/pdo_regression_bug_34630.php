<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_34630.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$driver = $db->getAttribute(PDO::ATTR_DRIVER_NAME);
$is_oci = $driver == 'oci';

if ($is_oci) {
    $db->exec('CREATE TABLE test34630 (id int NOT NULL PRIMARY KEY, val BLOB)');
} else {
    $db->exec('CREATE TABLE test34630 (id int NOT NULL PRIMARY KEY, val VARCHAR(256))');
}
$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);

$fp = tmpfile();
fwrite($fp, "I am the LOB data");
rewind($fp);

if ($is_oci) {
    /* oracle is a bit different; you need to initiate a transaction otherwise
     * the empty blob will be committed implicitly when the statement is
     * executed */
    $db->beginTransaction();
    $insert = $db->prepare("insert into test34630 (id, val) values (1, EMPTY_BLOB()) RETURNING val INTO :blob");
} else {
    $insert = $db->prepare("insert into test34630 (id, val) values (1, :blob)");
}
$insert->bindValue(':blob', $fp, PDO::PARAM_LOB);
$insert->execute();
$insert = null;

$db->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);
var_dump($db->query("SELECT * from test34630")->fetchAll(PDO::FETCH_ASSOC));

?>
