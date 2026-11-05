<?php
// requires: pdo_mysql
// ATTR_MAX_BUFFER_SIZE and friends sit in an `#ifndef PDO_USE_MYSQLND` block:
// a mysqlnd build does not declare them, so the class must not have them
$r = new ReflectionClass('Pdo\Mysql');
var_dump($r->hasConstant('ATTR_MAX_BUFFER_SIZE'));
var_dump($r->hasConstant('ATTR_READ_DEFAULT_FILE'));
var_dump($r->hasConstant('ATTR_READ_DEFAULT_GROUP'));
var_dump($r->hasConstant('ATTR_INIT_COMMAND'));
var_dump(Pdo\Mysql::ATTR_INIT_COMMAND);
