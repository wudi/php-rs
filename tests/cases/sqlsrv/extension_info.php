<?php
// requires: sqlsrv pdo_sqlsrv
// Offline checks for ext/sqlsrv and ext/pdo_sqlsrv (no live SQL Server required).

assert(extension_loaded('sqlsrv'), 'sqlsrv should be loaded');
assert(extension_loaded('pdo_sqlsrv'), 'pdo_sqlsrv should be loaded');
assert(in_array('sqlsrv', PDO::getAvailableDrivers(), true), 'sqlsrv should be in PDO drivers');

// sqlsrv constants
assert(SQLSRV_FETCH_NUMERIC === 1);
assert(SQLSRV_FETCH_ASSOC === 2);
assert(SQLSRV_FETCH_BOTH === 3);
assert(SQLSRV_ERR_ERRORS === 0);
assert(SQLSRV_ERR_WARNINGS === 1);
assert(SQLSRV_ERR_ALL === 2);
assert(SQLSRV_CURSOR_FORWARD === 'forward');
assert(SQLSRV_CURSOR_STATIC === 'static');
assert(SQLSRV_CURSOR_CLIENT_BUFFERED === 'buffered');
assert(SQLSRV_TXN_READ_COMMITTED === 2);
assert(SQLSRV_TXN_SNAPSHOT === 32);

// sqlsrv helper functions
assert(is_int(SQLSRV_PHPTYPE_STRING('UTF-8')));
assert(is_int(SQLSRV_PHPTYPE_STREAM(SQLSRV_ENC_BINARY)));
assert(is_int(SQLSRV_SQLTYPE_VARCHAR(100)));
assert(is_int(SQLSRV_SQLTYPE_NVARCHAR('max')));
assert(is_int(SQLSRV_SQLTYPE_DECIMAL(10, 2)));

// sqlsrv_configure / sqlsrv_get_config
assert(sqlsrv_get_config('WarningsReturnAsErrors') === 1);
assert(sqlsrv_configure('WarningsReturnAsErrors', false) === true);
assert(sqlsrv_get_config('WarningsReturnAsErrors') === 0);
assert(sqlsrv_configure('ClientBufferMaxKBSize', 20480) === true);
assert(sqlsrv_get_config('ClientBufferMaxKBSize') === 20480);
assert(sqlsrv_configure('NoSuchSetting', 1) === false);
$errs = sqlsrv_errors();
assert(is_array($errs) && count($errs) === 1);
assert($errs[0]['SQLSTATE'] === 'IMSSP');

// PDO::SQLSRV_* constants
assert(PDO::SQLSRV_ENCODING_UTF8 === 65001);
assert(PDO::SQLSRV_ENCODING_BINARY === 2);
assert(PDO::SQLSRV_ATTR_ENCODING === 1000);
assert(PDO::SQLSRV_ATTR_QUERY_TIMEOUT === 1001);
assert(PDO::SQLSRV_ATTR_FETCHES_NUMERIC_TYPE === 1005);
assert(PDO::SQLSRV_ATTR_FETCHES_DATETIME_TYPE === 1006);
assert(PDO::SQLSRV_CURSOR_CLIENT_BUFFERED === 'buffered');
assert(PDO::SQLSRV_TXN_READ_COMMITTED === 'READ_COMMITTED');
assert(PDO::SQLSRV_PARAM_OUT_DEFAULT_SIZE === -1);

// Invalid DSN should throw PDOException
$threw = false;
try {
    new PDO('sqlsrv:Database=master');
} catch (PDOException $e) {
    $threw = str_contains($e->getMessage(), 'Server');
}
assert($threw, 'Missing Server in DSN must throw PDOException');

// Invalid option in sqlsrv_connect should return false and populate sqlsrv_errors()
$bad = sqlsrv_connect('127.0.0.1,1433', ['UnknownOption' => 1]);
assert($bad === false);
$errs = sqlsrv_errors();
assert(is_array($errs) && str_contains($errs[0]['message'], 'UnknownOption'));

echo "OK\n";
