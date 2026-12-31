#[cfg(all(feature = "ext-pdo-sqlsrv", feature = "ext-sqlsrv"))]
#[test]
fn extension_info() {
    super::Case::new(
        "sqlsrv/extension_info.php",
        r#"<?php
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
assert(sqlsrv_get_config('WarningsReturnAsErrors') === true);
assert(sqlsrv_configure('WarningsReturnAsErrors', false) === true);
assert(sqlsrv_get_config('WarningsReturnAsErrors') === false);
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
assert(PDO::SQLSRV_CURSOR_BUFFERED === 42);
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
"#,
    )
    .check(b"OK\n", 0);
}

#[cfg(all(feature = "ext-pdo-sqlsrv", feature = "ext-sqlsrv"))]
// Calibrated with PHP 8.5.14-dev, SQLSRV and PDO_SQLSRV 5.13.3 on Azure SQL Edge.
#[ignore = "requires isolated SQL Server and SQLSRV_TEST_SERVER, SQLSRV_TEST_USER, SQLSRV_TEST_PASS"]
#[test]
fn live_integration() {
    for key in ["SQLSRV_TEST_SERVER", "SQLSRV_TEST_USER", "SQLSRV_TEST_PASS"] {
        assert!(
            std::env::var(key).is_ok_and(|s| !s.is_empty()),
            "missing {key}"
        );
    }
    super::Case::new("sqlsrv/live_integration.php", r#"<?php
// requires: sqlsrv pdo_sqlsrv
// Live SQL Server integration test for ext/sqlsrv and ext/pdo_sqlsrv.

$server = getenv('SQLSRV_TEST_SERVER');
$user = getenv('SQLSRV_TEST_USER');
$pass = getenv('SQLSRV_TEST_PASS');

// ---- 1. Procedural sqlsrv CRUD, types, cursors, multi-result, transactions ----
$conn = sqlsrv_connect($server, [
    'Database' => 'master',
    'UID' => $user,
    'PWD' => $pass,
    'Encrypt' => true,
    'TrustServerCertificate' => true,
    'ReturnDatesAsStrings' => false,
]);
assert(is_resource($conn), 'sqlsrv_connect failed: ' . var_export(sqlsrv_errors(), true));
assert(get_resource_type($conn) === 'SQL Server Connection');
assert(get_debug_type($conn) === "resource (SQL Server Connection)");

$clientInfo = sqlsrv_client_info($conn);
assert(is_array($clientInfo) && isset($clientInfo['ExtensionVer']));
$serverInfo = sqlsrv_server_info($conn);
assert(is_array($serverInfo) && $serverInfo['CurrentDatabase'] === 'master');

$stmt = sqlsrv_query($conn, "SELECT 42 AS n, N'hello' AS s, CAST(12.34 AS DECIMAL(10,2)) AS d, CAST('2026-05-01' AS DATE) AS dt");
assert(is_resource($stmt) && get_resource_type($stmt) === 'SQL Server Statement');
assert(get_debug_type($stmt) === "resource (SQL Server Statement)");
assert(sqlsrv_has_rows($stmt) === true);
assert(sqlsrv_num_fields($stmt) === 4);

$meta = sqlsrv_field_metadata($stmt);
assert(is_array($meta) && count($meta) === 4 && $meta[0]['Name'] === 'n');

$row = sqlsrv_fetch_array($stmt, SQLSRV_FETCH_ASSOC);
assert($row['n'] === 42);
assert($row['s'] === 'hello');
assert($row['d'] === '12.34');
assert($row['dt'] instanceof DateTime);
assert($row['dt']->format('Y-m-d') === '2026-05-01');
assert(sqlsrv_free_stmt($stmt) === true);

// Prepared statement + scrollable cursor
$scroll = sqlsrv_prepare(
    $conn,
    'SELECT v FROM (VALUES (?), (?), (?)) AS t(v)',
    [10, 20, 30],
    ['Scrollable' => SQLSRV_CURSOR_STATIC],
);
assert(sqlsrv_execute($scroll) === true);
assert(sqlsrv_num_rows($scroll) === 3);
assert(sqlsrv_fetch_array($scroll, SQLSRV_FETCH_NUMERIC, SQLSRV_SCROLL_LAST)[0] === 30);
assert(sqlsrv_fetch_array($scroll, SQLSRV_FETCH_NUMERIC, SQLSRV_SCROLL_FIRST)[0] === 10);
assert(sqlsrv_fetch_array($scroll, SQLSRV_FETCH_NUMERIC, SQLSRV_SCROLL_ABSOLUTE, 1)[0] === 20);
sqlsrv_free_stmt($scroll);

// Multiple result sets
$multi = sqlsrv_query($conn, 'SELECT 1 AS a; SELECT 2 AS b;');
assert(sqlsrv_fetch_array($multi, SQLSRV_FETCH_ASSOC)['a'] === 1);
assert(sqlsrv_next_result($multi) === true);
assert(sqlsrv_fetch_array($multi, SQLSRV_FETCH_ASSOC)['b'] === 2);
assert(sqlsrv_next_result($multi) === null);
sqlsrv_free_stmt($multi);

// Transaction rollback on temp table
assert(sqlsrv_query($conn, 'CREATE TABLE #phprs_tx (id INT IDENTITY(1,1), name NVARCHAR(50))') !== false);
assert(sqlsrv_begin_transaction($conn) === true);
$ins = sqlsrv_query($conn, 'INSERT INTO #phprs_tx (name) VALUES (?)', ['rolled_back']);
assert(sqlsrv_rows_affected($ins) === 1);
assert(sqlsrv_rollback($conn) === true);
$cnt = sqlsrv_query($conn, 'SELECT COUNT(*) AS c FROM #phprs_tx');
assert(sqlsrv_fetch_array($cnt, SQLSRV_FETCH_ASSOC)['c'] === 0);
sqlsrv_close($conn);

// ---- 2. pdo_sqlsrv CRUD, named params, lastInsertId, nextRowset, attributes ----
$dsn = "sqlsrv:Server={$server};Database=master;Encrypt=yes;TrustServerCertificate=yes";
$pdo = new PDO($dsn, $user, $pass, [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::SQLSRV_ATTR_FETCHES_NUMERIC_TYPE => true,
]);
assert($pdo->getAttribute(PDO::ATTR_DRIVER_NAME) === 'sqlsrv');
assert($pdo->getAttribute(PDO::SQLSRV_ATTR_FETCHES_NUMERIC_TYPE) === true);

$pdo->exec('CREATE TABLE #phprs_pdo (id INT IDENTITY(1,1), label NVARCHAR(50))');
$ins = $pdo->prepare('INSERT INTO #phprs_pdo (label) VALUES (:label)');
$ins->execute([':label' => 'alpha']);
assert($ins->rowCount() === 1);
assert($pdo->lastInsertId() === '1');

$sel = $pdo->prepare('SELECT id, label FROM #phprs_pdo WHERE id = ?');
$sel->execute([1]);
$prow = $sel->fetch(PDO::FETCH_ASSOC);
assert($prow['id'] === 1 && $prow['label'] === 'alpha');
$cmeta = $sel->getColumnMeta(0);
assert($cmeta['name'] === 'id' && $cmeta['sqlsrv:decl_type'] === 'int identity');

$plain = $pdo->query('SELECT CAST(1 AS INT) AS id');
assert($plain->getColumnMeta(0)['sqlsrv:decl_type'] === 'int');
assert($sel->getColumnMeta(0)['sqlsrv:decl_type'] === 'int identity');

$batch = $pdo->query('SELECT id + 1 AS n, id AS seq FROM #phprs_pdo; SELECT 1 AS n, 2 AS seq;');
assert($batch->getColumnMeta(0)['sqlsrv:decl_type'] === 'int');
assert($batch->getColumnMeta(1)['sqlsrv:decl_type'] === 'int identity');
assert($batch->nextRowset() === true);
assert($batch->getColumnMeta(1)['sqlsrv:decl_type'] === 'int');
$batch->closeCursor();

$sel->closeCursor();
$pdo->exec('DROP TABLE #phprs_pdo');
$pdo->exec('CREATE TABLE #phprs_pdo (id INT, label NVARCHAR(50))');
$sel->execute([1]);
assert($sel->getColumnMeta(0)['sqlsrv:decl_type'] === 'int');

$m = $pdo->query('SELECT 100 AS x; SELECT 200 AS y;');
assert($m->fetch(PDO::FETCH_ASSOC)['x'] === 100);
assert($m->nextRowset() === true);
assert($m->fetch(PDO::FETCH_ASSOC)['y'] === 200);
assert($m->nextRowset() === false);

echo "LIVE OK\n";
"#)
        .check(b"LIVE OK\n", 0);
}
