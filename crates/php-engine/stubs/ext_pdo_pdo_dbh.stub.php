<?php

/** @generate-class-entries */

/** @not-serializable */
class PDO
{
    /** @cvalue LONG_CONST(PDO_PARAM_NULL) */
    public const int PARAM_NULL = 0;
    /** @cvalue LONG_CONST(PDO_PARAM_BOOL) */
    public const int PARAM_BOOL = 5;
    /** @cvalue LONG_CONST(PDO_PARAM_INT) */
    public const int PARAM_INT = 1;
    /** @cvalue LONG_CONST(PDO_PARAM_STR) */
    public const int PARAM_STR = 2;
    /** @cvalue LONG_CONST(PDO_PARAM_LOB) */
    public const int PARAM_LOB = 3;
    /** @cvalue LONG_CONST(PDO_PARAM_STMT) */
    public const int PARAM_STMT = 4;
    /** @cvalue LONG_CONST(PDO_PARAM_INPUT_OUTPUT) */
    public const int PARAM_INPUT_OUTPUT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_STR_NATL) */
    public const int PARAM_STR_NATL = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_STR_CHAR) */
    public const int PARAM_STR_CHAR = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_PARAM_EVT_ALLOC) */
    public const int PARAM_EVT_ALLOC = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_FREE) */
    public const int PARAM_EVT_FREE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_EXEC_PRE) */
    public const int PARAM_EVT_EXEC_PRE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_EXEC_POST) */
    public const int PARAM_EVT_EXEC_POST = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_FETCH_PRE) */
    public const int PARAM_EVT_FETCH_PRE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_FETCH_POST) */
    public const int PARAM_EVT_FETCH_POST = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_PARAM_EVT_NORMALIZE) */
    public const int PARAM_EVT_NORMALIZE = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_FETCH_USE_DEFAULT) */
    public const int FETCH_DEFAULT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_LAZY) */
    public const int FETCH_LAZY = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ASSOC) */
    public const int FETCH_ASSOC = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_NUM) */
    public const int FETCH_NUM = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_BOTH) */
    public const int FETCH_BOTH = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_OBJ) */
    public const int FETCH_OBJ = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_BOUND) */
    public const int FETCH_BOUND = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_COLUMN) */
    public const int FETCH_COLUMN = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_CLASS) */
    public const int FETCH_CLASS = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_INTO) */
    public const int FETCH_INTO = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_FUNC) */
    public const int FETCH_FUNC = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_GROUP) */
    public const int FETCH_GROUP = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_UNIQUE) */
    public const int FETCH_UNIQUE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_KEY_PAIR) */
    public const int FETCH_KEY_PAIR = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_CLASSTYPE) */
    public const int FETCH_CLASSTYPE = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_FETCH_SERIALIZE) */
    public const int FETCH_SERIALIZE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_PROPS_LATE) */
    public const int FETCH_PROPS_LATE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_NAMED) */
    public const int FETCH_NAMED = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_ATTR_AUTOCOMMIT) */
    public const int ATTR_AUTOCOMMIT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_PREFETCH) */
    public const int ATTR_PREFETCH = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_TIMEOUT) */
    public const int ATTR_TIMEOUT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_ERRMODE) */
    public const int ATTR_ERRMODE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_SERVER_VERSION) */
    public const int ATTR_SERVER_VERSION = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_CLIENT_VERSION) */
    public const int ATTR_CLIENT_VERSION = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_SERVER_INFO) */
    public const int ATTR_SERVER_INFO = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_CONNECTION_STATUS) */
    public const int ATTR_CONNECTION_STATUS = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_CASE) */
    public const int ATTR_CASE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_CURSOR_NAME) */
    public const int ATTR_CURSOR_NAME = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_CURSOR) */
    public const int ATTR_CURSOR = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_ORACLE_NULLS) */
    public const int ATTR_ORACLE_NULLS = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_PERSISTENT) */
    public const int ATTR_PERSISTENT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_STATEMENT_CLASS) */
    public const int ATTR_STATEMENT_CLASS = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_FETCH_TABLE_NAMES) */
    public const int ATTR_FETCH_TABLE_NAMES = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_FETCH_CATALOG_NAMES) */
    public const int ATTR_FETCH_CATALOG_NAMES = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_DRIVER_NAME) */
    public const int ATTR_DRIVER_NAME = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_STRINGIFY_FETCHES) */
    public const int ATTR_STRINGIFY_FETCHES = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_MAX_COLUMN_LEN) */
    public const int ATTR_MAX_COLUMN_LEN = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_EMULATE_PREPARES) */
    public const int ATTR_EMULATE_PREPARES = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_DEFAULT_FETCH_MODE) */
    public const int ATTR_DEFAULT_FETCH_MODE = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ATTR_DEFAULT_STR_PARAM) */
    public const int ATTR_DEFAULT_STR_PARAM = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_ERRMODE_SILENT) */
    public const int ERRMODE_SILENT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ERRMODE_WARNING) */
    public const int ERRMODE_WARNING = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_ERRMODE_EXCEPTION) */
    public const int ERRMODE_EXCEPTION = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_CASE_NATURAL) */
    public const int CASE_NATURAL = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_CASE_LOWER) */
    public const int CASE_LOWER = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_CASE_UPPER) */
    public const int CASE_UPPER = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_NULL_NATURAL) */
    public const int NULL_NATURAL = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_NULL_EMPTY_STRING) */
    public const int NULL_EMPTY_STRING = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_NULL_TO_STRING) */
    public const int NULL_TO_STRING = UNKNOWN;

    /** @cvalue PDO_ERR_NONE */
    public const string ERR_NONE = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_FETCH_ORI_NEXT) */
    public const int FETCH_ORI_NEXT = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ORI_PRIOR) */
    public const int FETCH_ORI_PRIOR = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ORI_FIRST) */
    public const int FETCH_ORI_FIRST = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ORI_LAST) */
    public const int FETCH_ORI_LAST = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ORI_ABS) */
    public const int FETCH_ORI_ABS = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_FETCH_ORI_REL) */
    public const int FETCH_ORI_REL = UNKNOWN;

    /** @cvalue LONG_CONST(PDO_CURSOR_FWDONLY) */
    public const int CURSOR_FWDONLY = UNKNOWN;
    /** @cvalue LONG_CONST(PDO_CURSOR_SCROLL) */
    public const int CURSOR_SCROLL = UNKNOWN;

    public function __construct(string $dsn, ?string $username = null, #[\SensitiveParameter] ?string $password = null, ?array $options = null) {}

    public static function connect(
        string $dsn,
        ?string $username = null,
        #[\SensitiveParameter] ?string $password = null,
        ?array $options = null
    ): static {}

    /** @tentative-return-type */
    public function beginTransaction(): bool {}

    /** @tentative-return-type */
    public function commit(): bool {}

    /** @tentative-return-type */
    public function errorCode(): ?string {}

    /** @tentative-return-type */
    public function errorInfo(): array {}

    /** @tentative-return-type */
    public function exec(string $statement): int|false {}

    /** @tentative-return-type */
    public function getAttribute(int $attribute): mixed {}

    /** @tentative-return-type */
    public static function getAvailableDrivers(): array {}

    /** @tentative-return-type */
    public function inTransaction(): bool {}

    /** @tentative-return-type */
    public function lastInsertId(?string $name = null): string|false {}

    /** @tentative-return-type */
    public function prepare(string $query, array $options = []): PDOStatement|false {}

    /** @tentative-return-type */
    public function query(string $query, ?int $fetchMode = null, mixed ...$fetchModeArgs): PDOStatement|false {}

    /** @tentative-return-type */
    public function quote(string $string, int $type = PDO::PARAM_STR): string|false {}

    /** @tentative-return-type */
    public function rollBack(): bool {}

    /** @tentative-return-type */
    public function setAttribute(int $attribute, mixed $value): bool {}

    /** @cvalue Pdo\Mysql::ATTR_USE_BUFFERED_QUERY */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_USE_BUFFERED_QUERY instead')]
    public const int MYSQL_ATTR_USE_BUFFERED_QUERY = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_LOCAL_INFILE */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_LOCAL_INFILE instead')]
    public const int MYSQL_ATTR_LOCAL_INFILE = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_INIT_COMMAND */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_INIT_COMMAND instead')]
    public const int MYSQL_ATTR_INIT_COMMAND = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_COMPRESS */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_COMPRESS instead')]
    public const int MYSQL_ATTR_COMPRESS = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_DIRECT_QUERY */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_DIRECT_QUERY instead')]
    public const int MYSQL_ATTR_DIRECT_QUERY = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_FOUND_ROWS */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_FOUND_ROWS instead')]
    public const int MYSQL_ATTR_FOUND_ROWS = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_IGNORE_SPACE */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_IGNORE_SPACE instead')]
    public const int MYSQL_ATTR_IGNORE_SPACE = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_KEY */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_KEY instead')]
    public const int MYSQL_ATTR_SSL_KEY = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_CERT */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_CERT instead')]
    public const int MYSQL_ATTR_SSL_CERT = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_CA */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_CA instead')]
    public const int MYSQL_ATTR_SSL_CA = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_CAPATH */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_CAPATH instead')]
    public const int MYSQL_ATTR_SSL_CAPATH = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_CIPHER */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_CIPHER instead')]
    public const int MYSQL_ATTR_SSL_CIPHER = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SERVER_PUBLIC_KEY */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SERVER_PUBLIC_KEY instead')]
    public const int MYSQL_ATTR_SERVER_PUBLIC_KEY = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_MULTI_STATEMENTS */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_MULTI_STATEMENTS instead')]
    public const int MYSQL_ATTR_MULTI_STATEMENTS = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_SSL_VERIFY_SERVER_CERT */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_SSL_VERIFY_SERVER_CERT instead')]
    public const int MYSQL_ATTR_SSL_VERIFY_SERVER_CERT = UNKNOWN;

    /** @cvalue Pdo\Mysql::ATTR_LOCAL_INFILE_DIRECTORY */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Mysql::ATTR_LOCAL_INFILE_DIRECTORY instead')]
    public const int MYSQL_ATTR_LOCAL_INFILE_DIRECTORY = UNKNOWN;
    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_CONNECTION_TIMEOUT instead')]
    public const int DBLIB_ATTR_CONNECTION_TIMEOUT = 1000;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_QUERY_TIMEOUT instead')]
    public const int DBLIB_ATTR_QUERY_TIMEOUT = 1001;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_STRINGIFY_UNIQUEIDENTIFIER instead')]
    public const int DBLIB_ATTR_STRINGIFY_UNIQUEIDENTIFIER = 1002;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_VERSION instead')]
    public const int DBLIB_ATTR_VERSION = 1003;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_TDS_VERSION instead')]
    public const int DBLIB_ATTR_TDS_VERSION = 1004;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_SKIP_EMPTY_ROWSETS instead')]
    public const int DBLIB_ATTR_SKIP_EMPTY_ROWSETS = 1005;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Dblib::ATTR_DATETIME_CONVERT instead')]
    public const int DBLIB_ATTR_DATETIME_CONVERT = 1006;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::ATTR_OPEN_FLAGS instead')]
    public const int SQLITE_ATTR_OPEN_FLAGS = 1000;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::ATTR_READONLY_STATEMENT instead')]
    public const int SQLITE_ATTR_READONLY_STATEMENT = 1001;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::ATTR_EXTENDED_RESULT_CODES instead')]
    public const int SQLITE_ATTR_EXTENDED_RESULT_CODES = 1002;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::DETERMINISTIC instead')]
    public const int SQLITE_DETERMINISTIC = 2048;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::OPEN_READONLY instead')]
    public const int SQLITE_OPEN_READONLY = 1;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::OPEN_READWRITE instead')]
    public const int SQLITE_OPEN_READWRITE = 2;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::OPEN_CREATE instead')]
    public const int SQLITE_OPEN_CREATE = 4;

    // Registered at MINIT by ext/pdo_odbc
    // (REGISTER_PDO_ODBC_CLASS_CONST_LONG_DEPRECATED_ALIAS_85), not in
    // pdo_dbh.stub.php. PDO_ATTR_DRIVER_SPECIFIC is 1000.
    #[\Deprecated(since: '8.5', message: 'use Pdo\Odbc::ATTR_USE_CURSOR_LIBRARY instead')]
    public const int ODBC_ATTR_USE_CURSOR_LIBRARY = 1000;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Odbc::ATTR_ASSUME_UTF8 instead')]
    public const int ODBC_ATTR_ASSUME_UTF8 = 1001;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Odbc::SQL_USE_IF_NEEDED instead')]
    public const int ODBC_SQL_USE_IF_NEEDED = 0;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Odbc::SQL_USE_DRIVER instead')]
    public const int ODBC_SQL_USE_DRIVER = 2;

    #[\Deprecated(since: '8.5', message: 'use Pdo\Odbc::SQL_USE_ODBC instead')]
    public const int ODBC_SQL_USE_ODBC = 1;

    // Registered at MINIT by ext/pdo_pgsql (php_pdo.h
    // REGISTER_PDO_*_DEPRECATED_*), not declared in pdo_dbh.stub.php.
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::ATTR_DISABLE_PREPARES instead')]
    public const int PGSQL_ATTR_DISABLE_PREPARES = 1000;

    #[\Deprecated(since: '8.5')]
    public const int PGSQL_TRANSACTION_IDLE = 0;

    #[\Deprecated(since: '8.5')]
    public const int PGSQL_TRANSACTION_ACTIVE = 1;

    #[\Deprecated(since: '8.5')]
    public const int PGSQL_TRANSACTION_INTRANS = 2;

    #[\Deprecated(since: '8.5')]
    public const int PGSQL_TRANSACTION_INERROR = 3;

    #[\Deprecated(since: '8.5')]
    public const int PGSQL_TRANSACTION_UNKNOWN = 4;

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::createFunction() instead')]
    public function sqliteCreateFunction(string $name, callable $callback, int $numArgs = -1, int $flags = 0): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::createAggregate() instead')]
    public function sqliteCreateAggregate(string $name, callable $step, callable $finalize, int $numArgs = -1): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Sqlite::createCollation() instead')]
    public function sqliteCreateCollation(string $name, callable $callback): bool {}

    // `pdo_hash_methods` injects the pgsql driver's methods (pgsql_driver.stub.php)
    // on a pgsql connection; declaring them here is how php-rs models that.

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::copyFromArray() instead')]
    public function pgsqlCopyFromArray(string $tableName, array|Traversable $rows, string $separator = "\t", string $nullAs = "\\\\N", ?string $fields = null): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::copyFromFile() instead')]
    public function pgsqlCopyFromFile(string $tableName, string $filename, string $separator = "\t", string $nullAs = "\\\\N", ?string $fields = null): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::copyToArray() instead')]
    public function pgsqlCopyToArray(string $tableName, string $separator = "\t", string $nullAs = "\\\\N", ?string $fields = null): array|false {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::copyToFile() instead')]
    public function pgsqlCopyToFile(string $tableName, string $filename, string $separator = "\t", string $nullAs = "\\\\N", ?string $fields = null): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::lobCreate() instead')]
    public function pgsqlLOBCreate(): string|false {}

    /** @return resource|false */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::lobOpen() instead')]
    public function pgsqlLOBOpen(string $oid, string $mode = "rb") {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::lobUnlink() instead')]
    public function pgsqlLOBUnlink(string $oid): bool {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::getNotify() instead')]
    public function pgsqlGetNotify(int $fetchMode = PDO::FETCH_DEFAULT, int $timeoutMilliseconds = 0): array|false {}

    /** @tentative-return-type */
    #[\Deprecated(since: '8.5', message: 'use Pdo\Pgsql::getPid() instead')]
    public function pgsqlGetPid(): int {}
}
