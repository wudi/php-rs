<?php
// requires: pdo pdo_sqlite
$db = new PDO('sqlite::memory:');
$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_WARNING);
set_error_handler(function ($level, $message) use ($db) {
    echo $level, ': ', $message, "\n";
    echo 'nested query: ', $db->query('SELECT 42')->fetchColumn(), "\n";
    Fiber::suspend('paused');
    echo "resumed\n";
    return true;
});
$fiber = new Fiber(function () use ($db) {
    var_dump($db->getAttribute(-100));
    var_dump($db->errorCode());
});
var_dump($fiber->start());
$fiber->resume();
restore_error_handler();

$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);
try {
    $db->getAttribute(-100);
} catch (PDOException $e) {
    var_dump($e->getMessage(), $e->errorInfo);
}
