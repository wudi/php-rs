<?php
// requires: pdo_sqlite
// driver-specific PDO methods hang off the connection object, not the class:
// get_class_methods() never lists them and a connection only answers its own
// driver's (pdo_dbh.c: pdo_hash_methods / dbh_method_get)
$db = new PDO('sqlite::memory:');
var_dump(in_array('sqliteCreateFunction', get_class_methods('PDO')));
var_dump(method_exists($db, 'sqliteCreateFunction'));
var_dump(method_exists('PDO', 'sqliteCreateFunction'));
var_dump(is_callable([$db, 'sqliteCreateFunction']));
var_dump(is_callable([$db, 'pgsqlGetPid']));
var_dump($db->sqliteCreateFunction('f', fn($x) => $x * 2));
var_dump($db->query('SELECT f(21)')->fetchColumn());
