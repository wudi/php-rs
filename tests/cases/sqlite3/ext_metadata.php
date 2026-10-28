<?php
// sqlite3 extension registration, INI entries and constants
var_dump(extension_loaded('sqlite3'));
var_dump(in_array('sqlite3', get_loaded_extensions(), true));
var_dump(phpversion('sqlite3') === PHP_VERSION);
var_dump(get_extension_funcs('sqlite3'));
var_dump(ini_get('sqlite3.defensive'));
var_dump(ini_get('sqlite3.extension_dir'));
var_dump(ini_get_all('sqlite3'));

foreach (['SQLite3', 'SQLite3Stmt', 'SQLite3Result', 'SQLite3Exception'] as $c) {
    var_dump($c, class_exists($c));
}
var_dump(SQLite3::OK, SQLite3::DENY, SQLite3::IGNORE);
var_dump(SQLITE3_ASSOC, SQLITE3_NUM, SQLITE3_BOTH);
var_dump(SQLITE3_OPEN_READONLY, SQLITE3_OPEN_READWRITE, SQLITE3_OPEN_CREATE, SQLITE3_DETERMINISTIC);
var_dump((new ReflectionClass('SQLite3'))->isFinal());
var_dump(get_parent_class(new SQLite3(':memory:')));
echo "Done\n";
