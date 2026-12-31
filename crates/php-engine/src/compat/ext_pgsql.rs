#[cfg(feature = "ext-pgsql")]
#[test]
fn registration() {
    // The Linux constant table comes from the libpq 15 reference build.
    let (version, chunk) = if cfg!(target_os = "linux") {
        ("15.20", "")
    } else {
        ("18.6", "PGSQL_TUPLES_CHUNK=12\n")
    };
    super::assert_php(
        r#"<?php
// Check the registered functions, PgSql classes, INI directives and phpinfo
// output. A pgsql connection is only needed for the connection tests.
var_dump(extension_loaded("pgsql"));
var_dump(extension_loaded("PGSQL"));
var_dump(phpversion("pgsql"));

$f = get_extension_funcs("pgsql");
var_dump(count($f));
var_dump(array_slice($f, 0, 4));

foreach (["PgSql\\Connection", "PgSql\\Result", "PgSql\\Lob"] as $name) {
    $r = new ReflectionClass($name);
    var_dump($r->isFinal());
    var_dump($r->getParentClass());
    var_dump(count($r->getMethods()));
    try {
        new $name();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

// the constructor hook is what refuses, so an unserialize() cannot make one
var_dump(unserialize(serialize(new ArrayObject())) instanceof ArrayObject);

foreach (["pgsql.allow_persistent", "pgsql.auto_reset_persistent", "pgsql.ignore_notice",
          "pgsql.log_notice", "pgsql.max_links", "pgsql.max_persistent"] as $k) {
    echo $k, "=", ini_get($k), "\n";
}

$c = (new ReflectionExtension("pgsql"))->getConstants();
ksort($c);
foreach ($c as $k => $v) {
    echo $k, "=", var_export($v, true), "\n";
}
"#,
        format!(
            r#"bool(true)
bool(true)
string(10) "8.5.14-dev"
int(123)
array(4) {{
  [0]=>
  string(10) "pg_connect"
  [1]=>
  string(11) "pg_pconnect"
  [2]=>
  string(15) "pg_connect_poll"
  [3]=>
  string(8) "pg_close"
}}
bool(true)
bool(false)
int(0)
Cannot directly construct PgSql\Connection, use pg_connect() or pg_pconnect() instead
bool(true)
bool(false)
int(0)
Cannot directly construct PgSql\Result, use a dedicated function instead
bool(true)
bool(false)
int(0)
Cannot directly construct PgSql\Lob, use pg_lo_open() instead
bool(true)
pgsql.allow_persistent=1
pgsql.auto_reset_persistent=0
pgsql.ignore_notice=0
pgsql.log_notice=0
pgsql.max_links=-1
pgsql.max_persistent=-1
PGSQL_ASSOC=1
PGSQL_BAD_RESPONSE=5
PGSQL_BOTH=3
PGSQL_COMMAND_OK=1
PGSQL_CONNECTION_AUTH_OK=5
PGSQL_CONNECTION_AWAITING_RESPONSE=4
PGSQL_CONNECTION_BAD=1
PGSQL_CONNECTION_MADE=3
PGSQL_CONNECTION_OK=0
PGSQL_CONNECTION_SETENV=6
PGSQL_CONNECTION_STARTED=2
PGSQL_CONNECT_ASYNC=4
PGSQL_CONNECT_FORCE_NEW=2
PGSQL_CONV_FORCE_NULL=4
PGSQL_CONV_IGNORE_DEFAULT=2
PGSQL_CONV_IGNORE_NOT_NULL=8
PGSQL_COPY_IN=4
PGSQL_COPY_OUT=3
PGSQL_DIAG_COLUMN_NAME=99
PGSQL_DIAG_CONSTRAINT_NAME=110
PGSQL_DIAG_CONTEXT=87
PGSQL_DIAG_DATATYPE_NAME=100
PGSQL_DIAG_INTERNAL_POSITION=112
PGSQL_DIAG_INTERNAL_QUERY=113
PGSQL_DIAG_MESSAGE_DETAIL=68
PGSQL_DIAG_MESSAGE_HINT=72
PGSQL_DIAG_MESSAGE_PRIMARY=77
PGSQL_DIAG_SCHEMA_NAME=115
PGSQL_DIAG_SEVERITY=83
PGSQL_DIAG_SEVERITY_NONLOCALIZED=86
PGSQL_DIAG_SOURCE_FILE=70
PGSQL_DIAG_SOURCE_FUNCTION=82
PGSQL_DIAG_SOURCE_LINE=76
PGSQL_DIAG_SQLSTATE=67
PGSQL_DIAG_STATEMENT_POSITION=80
PGSQL_DIAG_TABLE_NAME=116
PGSQL_DML_ASYNC=1024
PGSQL_DML_ESCAPE=4096
PGSQL_DML_EXEC=512
PGSQL_DML_NO_CONV=256
PGSQL_DML_STRING=2048
PGSQL_EMPTY_QUERY=0
PGSQL_ERRORS_DEFAULT=1
PGSQL_ERRORS_SQLSTATE=3
PGSQL_ERRORS_TERSE=0
PGSQL_ERRORS_VERBOSE=2
PGSQL_FATAL_ERROR=7
PGSQL_LIBPQ_VERSION='{version}'
PGSQL_LIBPQ_VERSION_STR='{version}'
PGSQL_NONFATAL_ERROR=6
PGSQL_NOTICE_ALL=2
PGSQL_NOTICE_CLEAR=3
PGSQL_NOTICE_LAST=1
PGSQL_NUM=2
PGSQL_POLLING_ACTIVE=4
PGSQL_POLLING_FAILED=0
PGSQL_POLLING_OK=3
PGSQL_POLLING_READING=1
PGSQL_POLLING_WRITING=2
PGSQL_SEEK_CUR=1
PGSQL_SEEK_END=2
PGSQL_SEEK_SET=0
PGSQL_SHOW_CONTEXT_ALWAYS=2
PGSQL_SHOW_CONTEXT_ERRORS=1
PGSQL_SHOW_CONTEXT_NEVER=0
PGSQL_STATUS_LONG=1
PGSQL_STATUS_STRING=2
PGSQL_TRACE_REGRESS_MODE=2
PGSQL_TRACE_SUPPRESS_TIMESTAMPS=1
PGSQL_TRANSACTION_ACTIVE=1
PGSQL_TRANSACTION_IDLE=0
PGSQL_TRANSACTION_INERROR=3
PGSQL_TRANSACTION_INTRANS=2
PGSQL_TRANSACTION_UNKNOWN=4
{chunk}PGSQL_TUPLES_OK=2
"#
        )
        .as_bytes(),
        0,
    );
}
