<?php
// requires: sqlsrv pdo_sqlsrv
// Live SQL Server integration test for ext/sqlsrv and ext/pdo_sqlsrv.
// Run with: SQLSRV_TEST_SERVER=127.0.0.1,51433 SQLSRV_TEST_USER=sa SQLSRV_TEST_PASS='phpRs!Passw0rd'

$server = getenv('SQLSRV_TEST_SERVER');
if ($server === false || $server === '') {
    echo "SKIP: SQLSRV_TEST_SERVER not set\n";
    exit(0);
}
$user = getenv('SQLSRV_TEST_USER') ?: 'sa';
$pass = getenv('SQLSRV_TEST_PASS') ?: 'phpRs!Passw0rd';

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
assert(get_resource_type($conn) === 'SQLSRV Connection');

$clientInfo = sqlsrv_client_info($conn);
assert(is_array($clientInfo) && isset($clientInfo['ExtensionVer']));
$serverInfo = sqlsrv_server_info($conn);
assert(is_array($serverInfo) && $serverInfo['CurrentDatabase'] === 'master');

$stmt = sqlsrv_query($conn, "SELECT 42 AS n, N'hello' AS s, CAST(12.34 AS DECIMAL(10,2)) AS d, CAST('2026-05-01' AS DATE) AS dt");
assert(is_resource($stmt) && get_resource_type($stmt) === 'SQLSRV Statement');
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
assert($cmeta['name'] === 'id' && $cmeta['sqlsrv:decl_type'] === 'int');

$m = $pdo->query('SELECT 100 AS x; SELECT 200 AS y;');
assert($m->fetch(PDO::FETCH_ASSOC)['x'] === 100);
assert($m->nextRowset() === true);
assert($m->fetch(PDO::FETCH_ASSOC)['y'] === 200);
assert($m->nextRowset() === false);

echo "LIVE OK\n";
