/* Thin netsnmp bridge for php-rs ext/snmp. Logic mirrors php-src ext/snmp/snmp.c. */
#ifndef PHP_RS_SNMP_H
#define PHP_RS_SNMP_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PHP_RS_SNMP_MAX_OID_LEN 128
#define PHP_RS_SNMP_ERRSTR_LEN 256

#define PHP_RS_SNMP_CMD_GET (1 << 0)
#define PHP_RS_SNMP_CMD_GETNEXT (1 << 1)
#define PHP_RS_SNMP_CMD_SET (1 << 2)
#define PHP_RS_SNMP_CMD_WALK (1 << 3)
#define PHP_RS_SNMP_NUMERIC_KEYS (1 << 7)
#define PHP_RS_SNMP_ORIGINAL_NAMES_AS_KEYS (1 << 8)
#define PHP_RS_SNMP_USE_SUFFIX_AS_KEYS (1 << 9)

#define PHP_RS_SNMP_VALUE_LIBRARY (0 << 0)
#define PHP_RS_SNMP_VALUE_PLAIN (1 << 0)
#define PHP_RS_SNMP_VALUE_OBJECT (1 << 1)

#define PHP_RS_SNMP_ERRNO_NOERROR 0
#define PHP_RS_SNMP_ERRNO_GENERIC (1 << 1)
#define PHP_RS_SNMP_ERRNO_TIMEOUT (1 << 2)
#define PHP_RS_SNMP_ERRNO_ERROR_IN_REPLY (1 << 3)
#define PHP_RS_SNMP_ERRNO_OID_NOT_INCREASING (1 << 4)
#define PHP_RS_SNMP_ERRNO_OID_PARSING_ERROR (1 << 5)
#define PHP_RS_SNMP_ERRNO_MULTIPLE_SET_QUERIES (1 << 6)

#define PHP_RS_SNMP_RES_FALSE 0
#define PHP_RS_SNMP_RES_TRUE 1
#define PHP_RS_SNMP_RES_SCALAR 2
#define PHP_RS_SNMP_RES_ARRAY_PUSH 3
#define PHP_RS_SNMP_RES_ARRAY_ASSOC 4

/* Value payload kinds for result callbacks. */
#define PHP_RS_SNMP_VAL_NULL 0
#define PHP_RS_SNMP_VAL_STR 1
#define PHP_RS_SNMP_VAL_OBJECT 2

typedef struct snmp_session PhpRsSnmpSession;

typedef struct {
	char *oid; /* borrowed UTF-8 / byte string, NUL-terminated */
	char type;
	char *value; /* borrowed, NUL-terminated (SET) */
	unsigned long name[PHP_RS_SNMP_MAX_OID_LEN];
	size_t name_length;
} PhpRsSnmpVar;

typedef struct {
	int count;
	int offset;
	int step;
	long non_reps;
	long max_reps;
	int valueretrieval;
	int array_output;
	int oid_increasing_check;
	PhpRsSnmpVar *vars;
} PhpRsSnmpQuery;

typedef struct {
	int asn_type;
	int kind; /* PHP_RS_SNMP_VAL_* */
	const char *bytes;
	size_t len;
} PhpRsSnmpValue;

typedef void (*PhpRsSnmpWarnFn)(void *ctx, const char *msg);
typedef void (*PhpRsSnmpErrnoFn)(void *ctx, int err_type, const char *msg);
typedef void (*PhpRsSnmpResultFn)(
	void *ctx,
	int result_kind,
	const char *key,
	const PhpRsSnmpValue *value);

void php_rs_snmp_module_init(void);
void php_rs_snmp_module_shutdown(void);
const char *php_rs_snmp_lib_version(void);

int php_rs_snmp_ds_get_quick_print(void);
void php_rs_snmp_ds_set_quick_print(int v);
int php_rs_snmp_ds_get_enum_print(void);
void php_rs_snmp_ds_set_enum_print(int v);
int php_rs_snmp_ds_get_oid_output_format(void);
void php_rs_snmp_ds_set_oid_output_format(int v);

PhpRsSnmpSession *php_rs_snmp_session_alloc(void);
void php_rs_snmp_session_free(PhpRsSnmpSession **session);

/* peername and community are copied. is_v3 stores community as securityName. */
void php_rs_snmp_session_configure(
	PhpRsSnmpSession *session,
	long version,
	const char *peername,
	const char *community,
	size_t community_len,
	int is_v3,
	long timeout,
	long retries);

const char *php_rs_snmp_session_peername(const PhpRsSnmpSession *session);
long php_rs_snmp_session_timeout(const PhpRsSnmpSession *session);
long php_rs_snmp_session_retries(const PhpRsSnmpSession *session);

/*
 * Returns 0 on success.
 * Positive codes are ValueError cases (see snmp.rs).
 * Negative codes are soft failures (warning already emitted via warn).
 */
int php_rs_snmp_session_set_security(
	PhpRsSnmpSession *session,
	const char *sec_level,
	const char *auth_protocol, /* nullable */
	const char *auth_passphrase,
	const char *priv_protocol,
	const char *priv_passphrase,
	const char *context_name, /* nullable; borrowed pointer kept on session */
	const char *context_engine_id, /* nullable hex */
	unsigned auth_protocol_argnum,
	PhpRsSnmpWarnFn warn,
	void *warn_ctx);

/* Parse OID string into var->name. Empty string on WALK uses MIB root.
 * Returns 1 on success, 0 on failure. */
int php_rs_snmp_parse_oid_str(PhpRsSnmpVar *var, int is_walk);

/* Run GET/GETNEXT/SET/WALK. Emits results via callbacks. Returns 1 if the
 * PHP return should be the accumulated result, 0 if FALSE was forced. */
int php_rs_snmp_internal(
	PhpRsSnmpSession *session,
	int st,
	PhpRsSnmpQuery *query,
	PhpRsSnmpWarnFn warn,
	PhpRsSnmpErrnoFn errno_cb,
	PhpRsSnmpResultFn result_cb,
	void *ctx);

int php_rs_snmp_read_mib(const char *filename, char *errbuf, size_t errbuf_len);

#ifdef __cplusplus
}
#endif

#endif /* PHP_RS_SNMP_H */
