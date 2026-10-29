/* Thin C bridge over libmysqlclient for ext/pdo_mysql.
 *
 * The reference PHP statically links mysqlnd, so pdo_mysql has to reproduce
 * mysqlnd's observable behaviour on top of libmysql. Everything that needs the
 * real MYSQL/MYSQL_STMT/MYSQL_BIND layout (which would be fragile to mirror in
 * Rust) lives here; value conversion stays in Rust, driven by the field
 * metadata copied out below.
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
 * duration of this call. */
int pdo_mysql_shim_stmt_execute(MYSQL_STMT *stmt,
                                const pdo_mysql_shim_param *params,
                                unsigned int nparams);

/* `mysql_float_to_double` (ext/mysqlnd/mysql_float_to_double.h): a float read
 * from the binary protocol is rounded through a textual form, not widened. */
double pdo_mysql_shim_float_to_double(float f, int decimals);

#endif
