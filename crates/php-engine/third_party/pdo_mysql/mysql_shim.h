/* Thin C bridge over libmysqlclient for ext/pdo_mysql and ext/mysqli.
 *
 * The reference PHP statically links mysqlnd, so both extensions have to
 * reproduce mysqlnd's observable behaviour on top of libmysql. Everything that
 * needs the real MYSQL/MYSQL_STMT/MYSQL_BIND layout (which would be fragile to
 * mirror in Rust) lives here; value conversion stays in Rust, driven by the
 * field metadata copied out below.
 */
#ifndef PDO_MYSQL_SHIM_H
#define PDO_MYSQL_SHIM_H

#include <mysql.h>

typedef struct {
  const char *name;
  unsigned long name_length;
  const char *org_name;
  unsigned long org_name_length;
  const char *table;
  unsigned long table_length;
  const char *org_table;
  unsigned long org_table_length;
  const char *db;
  unsigned long db_length;
  const char *def;
  unsigned long def_length;
  unsigned long length;
  unsigned long max_length;
  unsigned int flags;
  unsigned int decimals;
  unsigned int charsetnr;
  unsigned int type;
} pdo_mysql_shim_field;

/* Field metadata for one result set. `out` must hold `n` entries. */
void pdo_mysql_shim_fields(MYSQL_RES *res, pdo_mysql_shim_field *out);
unsigned int pdo_mysql_shim_field_count(MYSQL_RES *res);
unsigned long long pdo_mysql_shim_num_rows(MYSQL_RES *res);

/* Values `pdo_mysql_in_transaction` and getWarningCount read out of MYSQL. */
unsigned int pdo_mysql_shim_server_status(MYSQL *m);
unsigned int pdo_mysql_shim_warning_count(MYSQL *m);
unsigned int pdo_mysql_shim_proto_info(MYSQL *m);

/* One result row: `mysql_stmt_fetch` into a binding of zero-length string
 * buffers, then `mysql_stmt_fetch_column` per column, which is what mysqlnd's
 * per-column zval binding amounts to (and does not truncate long columns the
 * way a fixed buffer would). */
typedef struct pdo_mysql_shim_result pdo_mysql_shim_result;

pdo_mysql_shim_result *pdo_mysql_shim_result_new(MYSQL_STMT *stmt,
                                                 unsigned int nfields);
/* 0 = row available, 1 = no more rows, -1 = error. */
int pdo_mysql_shim_result_fetch(pdo_mysql_shim_result *r);
/* Borrowed pointer into the shim's row buffer; valid until the next fetch. */
int pdo_mysql_shim_result_column(pdo_mysql_shim_result *r, unsigned int i,
                                 const char **buf, unsigned long *len,
                                 int *is_null);
void pdo_mysql_shim_result_free(pdo_mysql_shim_result *r);

/* Bound parameter value, tagged with the type mysqlnd would send. */
enum {
  PDO_MYSQL_SHIM_NULL = 0,
  PDO_MYSQL_SHIM_LONG = 1,
  PDO_MYSQL_SHIM_DOUBLE = 2,
  PDO_MYSQL_SHIM_STRING = 3
};

typedef struct {
  int type;
  long long lval;
  double dval;
  const char *str;
  unsigned long len;
} pdo_mysql_shim_param;

/* Binds every parameter, then executes; the buffers only have to live for the
 * duration of this call. `sql` is the prepared text: libmysql refuses to
 * re-execute over changed result metadata (CR_NEW_STMT_METADATA) until the
 * statement is prepared again. */
int pdo_mysql_shim_stmt_execute(MYSQL_STMT *stmt,
                                const pdo_mysql_shim_param *params,
                                unsigned int nparams, const char *sql,
                                unsigned long sqllen);

/* `mysql_float_to_double` (ext/mysqlnd/mysql_float_to_double.h): a float read
 * from the binary protocol is rounded through a textual form, not widened. */
double pdo_mysql_shim_float_to_double(float f, int decimals);

/* ---- ext/mysqli ---------------------------------------------------------- */

/* `MYSQL` fields ext/mysqli reads directly (mysqli_prop.c,
 * mysqli_api.c:mysqli_get_host_info). */
typedef struct {
  unsigned int server_status;
  unsigned int warning_count;
  const char *host_info;
} pdo_mysql_shim_conn_info_t;

void pdo_mysql_shim_conn_info(MYSQL *m, pdo_mysql_shim_conn_info_t *out);

/* `mysql_get_character_set_info` without the client's MY_CHARSET_INFO layout
 * (mysqli_get_charset). The strings are borrowed from the library. */
typedef struct {
  unsigned int number;
  unsigned int state;
  const char *csname;
  const char *name;
  const char *comment;
  const char *dir;
  unsigned int mbminlen;
  unsigned int mbmaxlen;
} pdo_mysql_shim_charset;

void pdo_mysql_shim_charset_info(MYSQL *m, pdo_mysql_shim_charset *out);

/* The id and server status of a prepared statement, which ext/mysqli exposes
 * as `mysqli_stmt::$id` and reads for MYSQLI_REPORT_INDEX. */
unsigned long pdo_mysql_shim_stmt_id(MYSQL_STMT *stmt);
unsigned int pdo_mysql_shim_stmt_server_status(MYSQL_STMT *stmt);
unsigned int pdo_mysql_shim_stmt_warning_count(MYSQL_STMT *stmt);
/* `mysqlnd_stmt_more_results`: SERVER_MORE_RESULTS_EXISTS in the connection's
 * server status after the statement's execute. */
int pdo_mysql_shim_stmt_more_results(MYSQL_STMT *stmt);
/* Advance to the statement's next result set. The statement-level call also
 * refreshes stmt->field_count; the connection-level one does not. */
int pdo_mysql_shim_stmt_next_result(MYSQL_STMT *stmt);
/* Read and discard every unread row and result set of the last execute, which
 * mysqlnd does implicitly when the statement is executed again. */
void pdo_mysql_shim_stmt_drain(MYSQL_STMT *stmt);
/* The connection a statement belongs to (`mysqli_stmt_get_connection`). */
MYSQL *pdo_mysql_shim_stmt_connection(MYSQL_STMT *stmt);

/* `mysql_fetch_field` advances the field cursor; 0 when there is none left. */
int pdo_mysql_shim_fetch_field(MYSQL_RES *res, pdo_mysql_shim_field *out);
/* `mysql_fetch_field_direct` for column `i`. */
void pdo_mysql_shim_field_at(MYSQL_RES *res, unsigned long i,
                             pdo_mysql_shim_field *out);

#endif
