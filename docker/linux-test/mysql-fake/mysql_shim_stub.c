/* No-op stand-in for pdo_mysql/mysqli on the Linux socket-test build. */
#include "mysql_shim.h"

void pdo_mysql_shim_fields(MYSQL_RES *res, pdo_mysql_shim_field *out) {
  (void)res; (void)out;
}
unsigned int pdo_mysql_shim_field_count(MYSQL_RES *res) { (void)res; return 0; }
unsigned long long pdo_mysql_shim_num_rows(MYSQL_RES *res) { (void)res; return 0; }
unsigned int pdo_mysql_shim_server_status(MYSQL *m) { (void)m; return 0; }
unsigned int pdo_mysql_shim_warning_count(MYSQL *m) { (void)m; return 0; }
unsigned int pdo_mysql_shim_proto_info(MYSQL *m) { (void)m; return 0; }
int pdo_mysql_shim_conn_ready(MYSQL *m) { (void)m; return 0; }

pdo_mysql_shim_result *pdo_mysql_shim_result_new(MYSQL_STMT *stmt,
                                                 unsigned int nfields) {
  (void)stmt; (void)nfields; return 0;
}
int pdo_mysql_shim_result_fetch(pdo_mysql_shim_result *r) { (void)r; return 1; }
int pdo_mysql_shim_result_column(pdo_mysql_shim_result *r, unsigned int i,
                                 const char **buf, unsigned long *len,
                                 int *is_null) {
  (void)r; (void)i;
  if (buf) *buf = 0;
  if (len) *len = 0;
  if (is_null) *is_null = 1;
  return -1;
}
void pdo_mysql_shim_result_free(pdo_mysql_shim_result *r) { (void)r; }

int pdo_mysql_shim_stmt_execute(MYSQL_STMT *stmt,
                                const pdo_mysql_shim_param *params,
                                unsigned int nparams, const char *sql,
                                unsigned long sqllen) {
  (void)stmt; (void)params; (void)nparams; (void)sql; (void)sqllen;
  return 1;
}
double pdo_mysql_shim_float_to_double(float f, int decimals) {
  (void)decimals; return (double)f;
}
void pdo_mysql_shim_conn_info(MYSQL *m, pdo_mysql_shim_conn_info_t *out) {
  (void)m;
  out->server_status = 0; out->warning_count = 0; out->host_info = "";
}
void pdo_mysql_shim_charset_info(MYSQL *m, pdo_mysql_shim_charset *out) {
  (void)m;
  out->number = 0; out->state = 0; out->csname = ""; out->name = "";
  out->comment = ""; out->dir = ""; out->mbminlen = 1; out->mbmaxlen = 1;
}
unsigned long pdo_mysql_shim_stmt_id(MYSQL_STMT *s) { (void)s; return 0; }
unsigned int pdo_mysql_shim_stmt_server_status(MYSQL_STMT *s) {
  (void)s; return 0;
}
unsigned int pdo_mysql_shim_stmt_warning_count(MYSQL_STMT *s) {
  (void)s; return 0;
}
int pdo_mysql_shim_stmt_more_results(MYSQL_STMT *s) { (void)s; return 0; }
int pdo_mysql_shim_stmt_next_result(MYSQL_STMT *s) { (void)s; return 1; }
void pdo_mysql_shim_stmt_drain(MYSQL_STMT *s) { (void)s; }
MYSQL *pdo_mysql_shim_stmt_connection(MYSQL_STMT *s) { (void)s; return 0; }
int pdo_mysql_shim_fetch_field(MYSQL_RES *res, pdo_mysql_shim_field *out) {
  (void)res; (void)out; return 0;
}
void pdo_mysql_shim_field_at(MYSQL_RES *res, unsigned long i,
                             pdo_mysql_shim_field *out) {
  (void)res; (void)i; (void)out;
}
