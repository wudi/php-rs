/* Thin C bridge over libmysqlclient for ext/pdo_mysql. See mysql_shim.h. */
#include "mysql_shim.h"

#include <errmsg.h>
#include <stdlib.h>
#include <string.h>

void pdo_mysql_shim_fields(MYSQL_RES *res, pdo_mysql_shim_field *out) {
  unsigned int n = mysql_num_fields(res);
  MYSQL_FIELD *f = mysql_fetch_fields(res);
  for (unsigned int i = 0; i < n; i++) {
    out[i].name = f[i].name;
    out[i].name_length = f[i].name_length;
    out[i].org_name = f[i].org_name;
    out[i].org_name_length = f[i].org_name_length;
    out[i].table = f[i].table;
    out[i].table_length = f[i].table_length;
    out[i].org_table = f[i].org_table;
    out[i].org_table_length = f[i].org_table_length;
    out[i].db = f[i].db;
    out[i].db_length = f[i].db_length;
    out[i].def = f[i].def;
    out[i].def_length = f[i].def_length;
    out[i].length = f[i].length;
    out[i].max_length = f[i].max_length;
    out[i].flags = f[i].flags;
    out[i].decimals = f[i].decimals;
    out[i].charsetnr = f[i].charsetnr;
    out[i].type = (unsigned int)f[i].type;
  }
}

unsigned int pdo_mysql_shim_field_count(MYSQL_RES *res) {
  return mysql_num_fields(res);
}

unsigned long long pdo_mysql_shim_num_rows(MYSQL_RES *res) {
  return mysql_num_rows(res);
}

unsigned int pdo_mysql_shim_server_status(MYSQL *m) { return m->server_status; }
int pdo_mysql_shim_conn_ready(MYSQL *m) {
  return m && m->status == MYSQL_STATUS_READY;
}
unsigned int pdo_mysql_shim_warning_count(MYSQL *m) { return m->warning_count; }
unsigned int pdo_mysql_shim_proto_info(MYSQL *m) {
  return mysql_get_proto_info(m);
}

struct pdo_mysql_shim_result {
  MYSQL_STMT *stmt;
  unsigned int nfields;
  MYSQL_BIND *bind;
  bool *is_null;
  unsigned long *length;
  char **buf;
  unsigned long *cap;
};

pdo_mysql_shim_result *pdo_mysql_shim_result_new(MYSQL_STMT *stmt,
                                                 unsigned int nfields) {
  pdo_mysql_shim_result *r = calloc(1, sizeof(*r));
  if (!r) return NULL;
  r->stmt = stmt;
  r->nfields = nfields;
  if (!nfields) return r;
  r->bind = calloc(nfields, sizeof(MYSQL_BIND));
  r->is_null = calloc(nfields, sizeof(bool));
  r->length = calloc(nfields, sizeof(unsigned long));
  r->buf = calloc(nfields, sizeof(char *));
  r->cap = calloc(nfields, sizeof(unsigned long));
  if (!r->bind || !r->is_null || !r->length || !r->buf || !r->cap) {
    pdo_mysql_shim_result_free(r);
    return NULL;
  }
  for (unsigned int i = 0; i < nfields; i++) {
    /* zero-length string bindings: everything is read back with
     * mysql_stmt_fetch_column, which reports the true length regardless of
     * the buffer (mysqlnd binds one zval per column and has no width limit) */
    r->bind[i].buffer_type = MYSQL_TYPE_STRING;
    r->bind[i].buffer = NULL;
    r->bind[i].buffer_length = 0;
    r->bind[i].length = &r->length[i];
    r->bind[i].is_null = &r->is_null[i];
  }
  if (mysql_stmt_bind_result(stmt, r->bind)) {
    pdo_mysql_shim_result_free(r);
    return NULL;
  }
  return r;
}

int pdo_mysql_shim_result_fetch(pdo_mysql_shim_result *r) {
  int rc = mysql_stmt_fetch(r->stmt);
  if (rc == MYSQL_NO_DATA) return 1;
  if (rc != 0 && rc != MYSQL_DATA_TRUNCATED) return -1;
  return 0;
}

int pdo_mysql_shim_result_column(pdo_mysql_shim_result *r, unsigned int i,
                                 const char **buf, unsigned long *len,
                                 int *is_null) {
  if (i >= r->nfields) return -1;
  *is_null = r->is_null[i] ? 1 : 0;
  *len = 0;
  *buf = NULL;
  if (r->is_null[i]) return 0;
  /* `length` is the server's length prefix, which the binary protocol omits
   * for fixed-width numeric columns (a FLOAT reports 0), so start with a
   * working buffer and grow it when the value does not fit. 64 covers every
   * numeric and temporal text form. */
  unsigned long need = r->length[i] > 63 ? r->length[i] : 63;
  for (;;) {
    if (need + 1 > r->cap[i]) {
      char *nb = realloc(r->buf[i], need + 1);
      if (!nb) return -1;
      r->buf[i] = nb;
      r->cap[i] = need + 1;
    }
    MYSQL_BIND cb;
    memset(&cb, 0, sizeof cb);
    unsigned long outlen = 0;
    bool outnull = 0;
    cb.buffer_type = MYSQL_TYPE_STRING;
    cb.buffer = r->buf[i];
    cb.buffer_length = need + 1;
    cb.length = &outlen;
    cb.is_null = &outnull;
    if (mysql_stmt_fetch_column(r->stmt, &cb, i, 0)) return -1;
    if (outnull) {
      *is_null = 1;
      return 0;
    }
    if (outlen > need) {
      need = outlen;
      continue;
    }
    r->buf[i][outlen] = '\0';
    *buf = r->buf[i];
    *len = outlen;
    return 0;
  }
}

void pdo_mysql_shim_result_free(pdo_mysql_shim_result *r) {
  if (!r) return;
  if (r->bind && r->stmt->bind == r->bind) {
    /* libmysql has no unbind call (bind_result(NULL) dereferences it) and
     * keeps the array attached, so the next fetch would read freed memory */
    r->stmt->bind = NULL;
    r->stmt->bind_result_done = 0;
  }
  if (r->buf) {
    for (unsigned int i = 0; i < r->nfields; i++) free(r->buf[i]);
  }
  free(r->bind);
  free(r->is_null);
  free(r->length);
  free(r->buf);
  free(r->cap);
  free(r);
}

static int bind_params(MYSQL_STMT *stmt, const pdo_mysql_shim_param *params,
                       unsigned int nparams, MYSQL_BIND **out_bind,
                       unsigned long **out_lens) {
  MYSQL_BIND *bind = NULL;
  unsigned long *lens = NULL;
  *out_bind = NULL;
  *out_lens = NULL;
  if (nparams) {
    bind = calloc(nparams, sizeof(MYSQL_BIND));
    lens = calloc(nparams, sizeof(unsigned long));
    if (!bind || !lens) {
      free(bind);
      free(lens);
      return -1;
    }
    for (unsigned int i = 0; i < nparams; i++) {
      switch (params[i].type) {
        case PDO_MYSQL_SHIM_NULL:
          bind[i].buffer_type = MYSQL_TYPE_NULL;
          break;
        case PDO_MYSQL_SHIM_LONG:
          bind[i].buffer_type = MYSQL_TYPE_LONGLONG;
          bind[i].buffer = (void *)&params[i].lval;
          bind[i].is_unsigned = 0;
          break;
        case PDO_MYSQL_SHIM_DOUBLE:
          bind[i].buffer_type = MYSQL_TYPE_DOUBLE;
          bind[i].buffer = (void *)&params[i].dval;
          break;
        default:
          lens[i] = params[i].len;
          bind[i].buffer_type = MYSQL_TYPE_STRING;
          bind[i].buffer = (void *)params[i].str;
          bind[i].buffer_length = params[i].len;
          bind[i].length = &lens[i];
          break;
      }
      bind[i].param_number = i;
    }
    if (mysql_stmt_bind_param(stmt, bind)) {
      free(bind);
      free(lens);
      return -1;
    }
  }
  *out_bind = bind;
  *out_lens = lens;
  return 0;
}

int pdo_mysql_shim_stmt_execute(MYSQL_STMT *stmt,
                                const pdo_mysql_shim_param *params,
                                unsigned int nparams, const char *sql,
                                unsigned long sqllen) {
  MYSQL_BIND *bind = NULL;
  unsigned long *lens = NULL;
  if (bind_params(stmt, params, nparams, &bind, &lens)) return -1;
  int rc = mysql_stmt_execute(stmt);
  if (rc && sql && mysql_stmt_errno(stmt) == CR_NEW_STMT_METADATA) {
    /* the result metadata changed (ALTER TABLE): libmysql keeps the previous
     * result bindings and rejects the new column count, so prepare again,
     * which is what its own error message prescribes */
    free(bind);
    free(lens);
    bind = NULL;
    lens = NULL;
    if (!mysql_stmt_prepare(stmt, sql, sqllen) &&
        !bind_params(stmt, params, nparams, &bind, &lens)) {
      rc = mysql_stmt_execute(stmt);
    }
  }
  free(bind);
  free(lens);
  return rc ? -1 : 0;
}

/* ---- ext/mysqli ---------------------------------------------------------- */

void pdo_mysql_shim_conn_info(MYSQL *m, pdo_mysql_shim_conn_info_t *out) {
  out->server_status = m->server_status;
  out->warning_count = m->warning_count;
  out->host_info = m->host_info;
}

void pdo_mysql_shim_charset_info(MYSQL *m, pdo_mysql_shim_charset *out) {
  MY_CHARSET_INFO cs;
  memset(&cs, 0, sizeof cs);
  mysql_get_character_set_info(m, &cs);
  out->number = cs.number;
  out->state = cs.state;
  out->csname = cs.csname;
  out->name = cs.name;
  out->comment = cs.comment;
  out->dir = cs.dir;
  out->mbminlen = cs.mbminlen;
  out->mbmaxlen = cs.mbmaxlen;
}

unsigned long pdo_mysql_shim_stmt_id(MYSQL_STMT *stmt) { return stmt->stmt_id; }
unsigned int pdo_mysql_shim_stmt_server_status(MYSQL_STMT *stmt) {
  return stmt->server_status;
}
unsigned int pdo_mysql_shim_stmt_warning_count(MYSQL_STMT *stmt) {
  return stmt->mysql ? stmt->mysql->warning_count : 0;
}
MYSQL *pdo_mysql_shim_stmt_connection(MYSQL_STMT *stmt) { return stmt->mysql; }

int pdo_mysql_shim_stmt_more_results(MYSQL_STMT *stmt) {
  return stmt->mysql && (stmt->mysql->server_status & SERVER_MORE_RESULTS_EXISTS);
}

void pdo_mysql_shim_stmt_drain(MYSQL_STMT *stmt) {
  if (!stmt) return;
  for (;;) {
    /* read the unread rows first: only reaching the end of a result set makes
     * libmysql read the packet that carries SERVER_MORE_RESULTS_EXISTS */
    if ((stmt->state == MYSQL_STMT_EXECUTE_DONE ||
         stmt->state == MYSQL_STMT_FETCH_DONE) &&
        stmt->field_count) {
      pdo_mysql_shim_result *r =
          pdo_mysql_shim_result_new(stmt, stmt->field_count);
      if (!r) break;
      while (pdo_mysql_shim_result_fetch(r) == 0) {
      }
      pdo_mysql_shim_result_free(r);
    }
    if (!stmt->mysql ||
        !(stmt->mysql->server_status & SERVER_MORE_RESULTS_EXISTS))
      break;
    if (mysql_stmt_next_result(stmt)) break;
  }
}

int pdo_mysql_shim_stmt_next_result(MYSQL_STMT *stmt) {
  /* the statement-level call also refreshes stmt->field_count for the next
     result set; the connection-level one leaves it at the previous value */
  return mysql_stmt_next_result(stmt);
}

static void field_out(const MYSQL_FIELD *f, pdo_mysql_shim_field *out) {
  out->name = f->name;
  out->name_length = f->name_length;
  out->org_name = f->org_name;
  out->org_name_length = f->org_name_length;
  out->table = f->table;
  out->table_length = f->table_length;
  out->org_table = f->org_table;
  out->org_table_length = f->org_table_length;
  out->db = f->db;
  out->db_length = f->db_length;
  out->def = f->def;
  out->def_length = f->def_length;
  out->length = f->length;
  out->max_length = f->max_length;
  out->flags = f->flags;
  out->decimals = f->decimals;
  out->charsetnr = f->charsetnr;
  out->type = (unsigned int)f->type;
}

int pdo_mysql_shim_fetch_field(MYSQL_RES *res, pdo_mysql_shim_field *out) {
  MYSQL_FIELD *f = mysql_fetch_field(res);
  if (!f) return 0;
  field_out(f, out);
  return 1;
}

void pdo_mysql_shim_field_at(MYSQL_RES *res, unsigned long i,
                             pdo_mysql_shim_field *out) {
  MYSQL_FIELD *f = mysql_fetch_field_direct(res, i);
  if (!f) {
    memset(out, 0, sizeof *out);
    return;
  }
  field_out(f, out);
}
