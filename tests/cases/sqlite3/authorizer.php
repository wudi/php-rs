<?php
// SQLite3::setAuthorizer: allow/deny, argument reporting, null disables it
$db = new SQLite3(':memory:');
$db->enableExceptions(true);

$seen = [];
$db->setAuthorizer(function (int $action, ?string $a1 = null, ?string $a2 = null, ?string $db = null, ?string $trigger = null) use (&$seen) {
    $seen[] = [$action, $a1, $a2, $db, $trigger];
    return $action === SQLite3::SELECT || $action === SQLite3::READ ? SQLite3::OK : SQLite3::DENY;
});

var_dump($db->querySingle('SELECT 1'));
try {
    $db->exec('CREATE TABLE t (a)');
} catch (SQLite3Exception $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
foreach ($seen as $row) {
    var_dump($row[0] === SQLite3::SELECT, $row);
}

// returning IGNORE silences the error instead of denying
$db->setAuthorizer(fn(int $action) => $action === SQLite3::SELECT ? SQLite3::OK : SQLite3::IGNORE);
var_dump($db->exec('CREATE TABLE t (a)'));

// null removes the authorizer: everything is allowed again
$db->setAuthorizer(null);
var_dump($db->exec('CREATE TABLE u (b)'));
var_dump($db->exec('INSERT INTO u VALUES (1)'));

// a non-int return is an error at the next statement
$db->setAuthorizer(fn() => 'nope');
try {
    $db->querySingle('SELECT 1');
} catch (SQLite3Exception $e) {
    echo $e->getMessage(), "\n";
    echo $e->getPrevious()->getMessage(), "\n";
}

// out-of-range ints too
$db->setAuthorizer(fn() => 9000);
try {
    $db->querySingle('SELECT 1');
} catch (SQLite3Exception $e) {
    echo $e->getMessage(), "\n";
    echo $e->getPrevious()->getMessage(), "\n";
}
echo "Done\n";
