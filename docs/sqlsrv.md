# Use SQL Server (`sqlsrv` and `pdo_sqlsrv`) with php-rs

The built-in `sqlsrv` and `pdo_sqlsrv` extensions target the Microsoft Drivers
for PHP for SQL Server (`msphpsql` 5.12 API) over a pure-Rust TDS 7.x + `rustls`
backend (`tiberius`). No external Microsoft ODBC driver or unixODBC DSN setup
is required.

## Enable the extensions

Enable either or both extensions via Cargo features when building from source:

```sh
cargo build --release --locked -p php-cli --features ext-sqlsrv,ext-pdo-sqlsrv
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri sqlsrv
php-rs -n --ri pdo_sqlsrv
```

## Procedural `sqlsrv` example

```php
<?php
$server = getenv('SQLSRV_TEST_SERVER') ?: '127.0.0.1,1433';
$conn = sqlsrv_connect($server, [
    'Database' => 'master',
    'UID' => getenv('SQLSRV_TEST_USER') ?: 'sa',
    'PWD' => getenv('SQLSRV_TEST_PASS') ?: 'phpRs!Passw0rd',
    'Encrypt' => true,
    'TrustServerCertificate' => true,
]);

if ($conn === false) {
    var_dump(sqlsrv_errors());
    exit(1);
}

$stmt = sqlsrv_query($conn, 'SELECT ? + ? AS total', [20, 22]);
$row = sqlsrv_fetch_array($stmt, SQLSRV_FETCH_ASSOC);
var_dump($row['total']);
sqlsrv_free_stmt($stmt);
sqlsrv_close($conn);
```

## `pdo_sqlsrv` example

```php
<?php
$server = getenv('SQLSRV_TEST_SERVER') ?: '127.0.0.1,1433';
$dsn = "sqlsrv:Server={$server};Database=master;Encrypt=yes;TrustServerCertificate=yes";
$pdo = new PDO(
    $dsn,
    getenv('SQLSRV_TEST_USER') ?: 'sa',
    getenv('SQLSRV_TEST_PASS') ?: 'phpRs!Passw0rd',
    [
        PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
        PDO::SQLSRV_ATTR_FETCHES_NUMERIC_TYPE => true,
    ],
);

$stmt = $pdo->prepare('SELECT :a + :b AS total');
$stmt->execute([':a' => 20, ':b' => 22]);
var_dump($stmt->fetch(PDO::FETCH_ASSOC));
```

## Test against a live server

The repository's SQL Server fixture is Azure SQL Edge (it runs on Apple Silicon
and Linux). `scripts/test_servers.sh` starts it as `php-rs-mssql` on
`127.0.0.1:51433` with the `sa` password `phpRs!Passw0rd`. To start it by hand:

```sh
docker run -d --name php-rs-mssql \
  -e ACCEPT_EULA=Y -e SA_PASSWORD='phpRs!Passw0rd' -e MSSQL_PID=Developer \
  -p 127.0.0.1:51433:1433 mcr.microsoft.com/azure-sql-edge:latest
```

Wait for the server to accept logins, then run the offline and live cases:

```sh
cargo build --release --locked -p php-cli --features ext-sqlsrv,ext-pdo-sqlsrv
./target/release/php-rs -n tests/cases/sqlsrv/extension_info.php
SQLSRV_TEST_SERVER=127.0.0.1,51433 SQLSRV_TEST_USER=sa \
  SQLSRV_TEST_PASS='phpRs!Passw0rd' \
  ./target/release/php-rs -n tests/cases/sqlsrv/live_integration.php
```

`extension_info.php` needs no server and prints `OK`. `live_integration.php`
skips when `SQLSRV_TEST_SERVER` is unset and prints `LIVE OK` on success. The
Rust unit tests for DSN parsing, placeholder rewriting, type conversion and
cursor navigation run with:

```sh
cargo test -p php-engine --features ext-sqlsrv,ext-pdo-sqlsrv --locked -- sqlsrv
```

To exercise the Linux build, see
[SQL Server extensions on Linux](linux-testing.md#sql-server-extensions-on-linux).
Remove the fixture with `docker rm -f php-rs-mssql`.

## Behavior notes

- **Batches and parameters**: parameterized statements run through
  `sp_executesql`. Transaction control, `SET` and DDL such as
  `CREATE TABLE #tmp` run as plain SQL batches. This keeps `BEGIN TRANSACTION`
  from raising error 266 and keeps temporary tables alive for the session.
- **`PDO::lastInsertId()`**: returns `SCOPE_IDENTITY()`, falling back to
  `@@IDENTITY` for inserts made inside `sp_executesql`. With a table name it
  returns `IDENT_CURRENT()`.
- **`PDOStatement::rowCount()`**: reports the affected rows of the current
  result set and updates on `nextRowset()`.
- **Dates**: `sqlsrv` returns `DateTime` objects unless
  `ReturnDatesAsStrings` is true. `pdo_sqlsrv` returns strings unless
  `PDO::SQLSRV_ATTR_FETCHES_DATETIME_TYPE` is true.
- **Decimals**: `DECIMAL`, `NUMERIC` and `MONEY` return strings. Without
  `FormatDecimals`, values between -1 and 1 omit the leading zero, as in
  Microsoft's driver.

## Known differences from Microsoft's ODBC-based driver

- **Authentication**: SQL Server authentication (`UID`/`PWD`) is supported.
  Windows Integrated Auth / Kerberos / Azure AD interactive authentication are
  not implemented in the pure-Rust TDS backend.
- **Always Encrypted**: `ColumnEncryption=Enabled` is rejected with a clear
  diagnostic error.
- **Scrollable cursors**: `SQLSRV_CURSOR_STATIC`, `SQLSRV_CURSOR_KEYSET`,
  `SQLSRV_CURSOR_DYNAMIC`, and `SQLSRV_CURSOR_CLIENT_BUFFERED` use client-side
  buffered result sets bounded by `ClientBufferMaxKBSize`.
