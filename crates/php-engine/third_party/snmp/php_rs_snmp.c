/* Adapted from php-src ext/snmp/snmp.c for php-rs (netsnmp FFI core). */
#include "php_rs_snmp.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <locale.h>

#include <net-snmp/net-snmp-config.h>
#include <net-snmp/net-snmp-includes.h>

#ifndef HAVE_SHUTDOWN_SNMP_LOGGING
extern netsnmp_log_handler *logh_head;
#define shutdown_snmp_logging() \
	{ \
		snmp_disable_log(); \
		while (NULL != logh_head) \
			netsnmp_remove_loghandler(logh_head); \
	}
#endif

static const oid objid_mib[] = {1, 3, 6, 1, 2, 1};

void php_rs_snmp_module_init(void)
{
	netsnmp_log_handler *logh;
	init_snmp("snmpapp");
	/* net-snmp corrupts the CTYPE locale during initialization. */
	setlocale(LC_CTYPE, "C");
#ifdef NETSNMP_DS_LIB_DONT_PERSIST_STATE
	netsnmp_ds_set_boolean(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_DONT_PERSIST_STATE, 1);
#endif
	shutdown_snmp_logging();
	logh = netsnmp_register_loghandler(NETSNMP_LOGHANDLER_NONE, LOG_ERR);
	if (logh) {
		logh->pri_max = LOG_ERR;
	}
}

void php_rs_snmp_module_shutdown(void)
{
	snmp_shutdown("snmpapp");
}

const char *php_rs_snmp_lib_version(void)
{
	return netsnmp_get_version();
}

int php_rs_snmp_ds_get_quick_print(void)
{
	return netsnmp_ds_get_boolean(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_QUICK_PRINT);
}

void php_rs_snmp_ds_set_quick_print(int v)
{
	netsnmp_ds_set_boolean(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_QUICK_PRINT, v);
}

int php_rs_snmp_ds_get_enum_print(void)
{
	return netsnmp_ds_get_boolean(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_PRINT_NUMERIC_ENUM);
}

void php_rs_snmp_ds_set_enum_print(int v)
{
	netsnmp_ds_set_boolean(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_PRINT_NUMERIC_ENUM, v);
}

int php_rs_snmp_ds_get_oid_output_format(void)
{
	return netsnmp_ds_get_int(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_OID_OUTPUT_FORMAT);
}

void php_rs_snmp_ds_set_oid_output_format(int v)
{
	netsnmp_ds_set_int(NETSNMP_DS_LIBRARY_ID, NETSNMP_DS_LIB_OID_OUTPUT_FORMAT, v);
}

PhpRsSnmpSession *php_rs_snmp_session_alloc(void)
{
	PhpRsSnmpSession *session = (PhpRsSnmpSession *)calloc(1, sizeof(PhpRsSnmpSession));
	if (!session) {
		return NULL;
	}
	snmp_sess_init(session);
	return session;
}

static void session_free_field(u_char **p)
{
	if (p && *p) {
		free(*p);
		*p = NULL;
	}
}

void php_rs_snmp_session_free(PhpRsSnmpSession **session)
{
	if (!session || !*session) {
		return;
	}
	session_free_field((u_char **)&(*session)->peername);
	session_free_field(&(*session)->community);
	session_free_field((u_char **)&(*session)->securityName);
	session_free_field(&(*session)->contextEngineID);
	/* contextName is borrowed from PHP; do not free */
	(*session)->contextName = NULL;
	free(*session);
	*session = NULL;
}

void php_rs_snmp_session_configure(
	PhpRsSnmpSession *session,
	long version,
	const char *peername,
	const char *community,
	size_t community_len,
	int is_v3,
	long timeout,
	long retries)
{
	session->version = version;
	session->peername = strdup(peername ? peername : "");
	if (is_v3) {
		session->securityName = strdup(community ? community : "");
		session->securityNameLen = community_len;
	} else {
		session->authenticator = NULL;
		session->community = (u_char *)malloc(community_len + 1);
		if (session->community) {
			memcpy(session->community, community, community_len);
			session->community[community_len] = 0;
		}
		session->community_len = community_len;
	}
	session->retries = (int)retries;
	session->timeout = timeout;
}

const char *php_rs_snmp_session_peername(const PhpRsSnmpSession *session)
{
	return session && session->peername ? session->peername : "";
}

long php_rs_snmp_session_timeout(const PhpRsSnmpSession *session)
{
	return session ? session->timeout : -1;
}

long php_rs_snmp_session_retries(const PhpRsSnmpSession *session)
{
	return session ? session->retries : -1;
}

static int eq_ci(const char *a, const char *b)
{
	if (!a || !b) {
		return 0;
	}
	while (*a && *b) {
		char ca = *a++;
		char cb = *b++;
		if (ca >= 'A' && ca <= 'Z') {
			ca = (char)(ca - 'A' + 'a');
		}
		if (cb >= 'A' && cb <= 'Z') {
			cb = (char)(cb - 'A' + 'a');
		}
		if (ca != cb) {
			return 0;
		}
	}
	return *a == 0 && *b == 0;
}

/* Return codes match snmp.rs ValueError mapping. */
#define SEC_ERR_LEVEL 1
#define SEC_ERR_AUTH_PROTO 2
#define SEC_ERR_AUTH_PROTO_NULL 3
#define SEC_ERR_AUTH_PASS_NULL 4
#define SEC_ERR_PRIV_PROTO 5
#define SEC_ERR_PRIV_PROTO_NULL 6
#define SEC_ERR_PRIV_PASS_NULL 7
#define SEC_ERR_WARN (-1)

int php_rs_snmp_session_set_security(
	PhpRsSnmpSession *session,
	const char *sec_level,
	const char *auth_protocol,
	const char *auth_passphrase,
	const char *priv_protocol,
	const char *priv_passphrase,
	const char *context_name,
	const char *context_engine_id,
	unsigned auth_protocol_argnum,
	PhpRsSnmpWarnFn warn,
	void *warn_ctx)
{
	int snmp_errno;
	(void)auth_protocol_argnum;

	if (eq_ci(sec_level, "noAuthNoPriv") || eq_ci(sec_level, "nanp")) {
		session->securityLevel = SNMP_SEC_LEVEL_NOAUTH;
	} else if (eq_ci(sec_level, "authNoPriv") || eq_ci(sec_level, "anp")) {
		session->securityLevel = SNMP_SEC_LEVEL_AUTHNOPRIV;
	} else if (eq_ci(sec_level, "authPriv") || eq_ci(sec_level, "ap")) {
		session->securityLevel = SNMP_SEC_LEVEL_AUTHPRIV;
	} else {
		return SEC_ERR_LEVEL;
	}

	if (session->securityLevel == SNMP_SEC_LEVEL_AUTHNOPRIV
		|| session->securityLevel == SNMP_SEC_LEVEL_AUTHPRIV) {
		if (!auth_protocol) {
			return SEC_ERR_AUTH_PROTO_NULL;
		}
#ifndef DISABLE_MD5
		if (eq_ci(auth_protocol, "MD5")) {
			session->securityAuthProto = usmHMACMD5AuthProtocol;
			session->securityAuthProtoLen = USM_AUTH_PROTO_MD5_LEN;
		} else
#endif
		if (eq_ci(auth_protocol, "SHA")) {
			session->securityAuthProto = usmHMACSHA1AuthProtocol;
			session->securityAuthProtoLen = USM_AUTH_PROTO_SHA_LEN;
		} else {
			return SEC_ERR_AUTH_PROTO;
		}

		if (!auth_passphrase) {
			return SEC_ERR_AUTH_PASS_NULL;
		}
		session->securityAuthKeyLen = USM_AUTH_KU_LEN;
		if ((snmp_errno = generate_Ku(
				 session->securityAuthProto,
				 session->securityAuthProtoLen,
				 (u_char *)auth_passphrase,
				 strlen(auth_passphrase),
				 session->securityAuthKey,
				 &(session->securityAuthKeyLen)))) {
			char buf[512];
			snprintf(
				buf,
				sizeof(buf),
				"Error generating a key for authentication pass phrase '%s': %s",
				auth_passphrase,
				snmp_api_errstring(snmp_errno));
			if (warn) {
				warn(warn_ctx, buf);
			}
			return SEC_ERR_WARN;
		}

		if (session->securityLevel == SNMP_SEC_LEVEL_AUTHPRIV) {
			if (!priv_protocol) {
				return SEC_ERR_PRIV_PROTO_NULL;
			}
#ifndef NETSNMP_DISABLE_DES
			if (eq_ci(priv_protocol, "DES")) {
				session->securityPrivProto = usmDESPrivProtocol;
				session->securityPrivProtoLen = USM_PRIV_PROTO_DES_LEN;
			} else
#endif
#ifdef HAVE_AES
			if (eq_ci(priv_protocol, "AES128") || eq_ci(priv_protocol, "AES")) {
				session->securityPrivProto = usmAESPrivProtocol;
				session->securityPrivProtoLen = USM_PRIV_PROTO_AES_LEN;
			} else
#endif
			{
				return SEC_ERR_PRIV_PROTO;
			}

			if (!priv_passphrase) {
				return SEC_ERR_PRIV_PASS_NULL;
			}
			session->securityPrivKeyLen = USM_PRIV_KU_LEN;
			if ((snmp_errno = generate_Ku(
					 session->securityAuthProto,
					 session->securityAuthProtoLen,
					 (u_char *)priv_passphrase,
					 strlen(priv_passphrase),
					 session->securityPrivKey,
					 &(session->securityPrivKeyLen)))) {
				char buf[512];
				snprintf(
					buf,
					sizeof(buf),
					"Error generating a key for privacy pass phrase '%s': %s",
					priv_passphrase,
					snmp_api_errstring(snmp_errno));
				if (warn) {
					warn(warn_ctx, buf);
				}
				return SEC_ERR_WARN;
			}
		}
	}

	if (context_name) {
		session->contextName = (char *)context_name;
		session->contextNameLen = strlen(context_name);
	}

	if (context_engine_id && context_engine_id[0]) {
		size_t ebuf_len = 32, eout_len = 0;
		u_char *ebuf = (u_char *)malloc(ebuf_len);
		if (!ebuf) {
			return SEC_ERR_WARN;
		}
		if (!snmp_hex_to_binary(&ebuf, &ebuf_len, &eout_len, 0, context_engine_id)) {
			char buf[512];
			snprintf(buf, sizeof(buf), "Bad engine ID value '%s'", context_engine_id);
			if (warn) {
				warn(warn_ctx, buf);
			}
			free(ebuf);
			return SEC_ERR_WARN;
		}
		if (session->contextEngineID) {
			free(session->contextEngineID);
		}
		session->contextEngineID = ebuf;
		session->contextEngineIDLen = eout_len;
	}

	return 0;
}

int php_rs_snmp_parse_oid_str(PhpRsSnmpVar *var, int is_walk)
{
	if (!var || !var->oid) {
		return 0;
	}
	if (is_walk) {
		var->name_length = MAX_NAME_LEN;
		if (var->oid[0] != '\0') {
			if (!snmp_parse_oid(var->oid, var->name, &var->name_length)) {
				return 0;
			}
		} else {
			memcpy(var->name, objid_mib, sizeof(objid_mib));
			var->name_length = sizeof(objid_mib) / sizeof(oid);
		}
	} else {
		var->name_length = MAX_OID_LEN;
		if (!snmp_parse_oid(var->oid, var->name, &var->name_length)) {
			return 0;
		}
	}
	return 1;
}

static void php_rs_snmp_getvalue(
	struct variable_list *vars,
	int valueretrieval,
	PhpRsSnmpValue *out,
	char **owned)
{
	char sbuf[512];
	char *buf = sbuf;
	char *dbuf = NULL;
	int buflen = (int)sizeof(sbuf) - 1;
	int val_len = (int)vars->val_len;
	*owned = NULL;
	out->asn_type = vars->type;
	out->kind = PHP_RS_SNMP_VAL_STR;
	out->bytes = "";
	out->len = 0;

	while ((valueretrieval & PHP_RS_SNMP_VALUE_PLAIN) == 0) {
		*buf = '\0';
		if (snprint_value(buf, buflen, vars->name, vars->name_length, vars) == -1) {
			if (val_len > 512 * 1024) {
				break; /* caller warns */
			}
			val_len *= 2;
		} else {
			break;
		}
		if (buf == dbuf) {
			dbuf = (char *)realloc(dbuf, (size_t)val_len + 1);
		} else {
			dbuf = (char *)malloc((size_t)val_len + 1);
		}
		if (!dbuf) {
			return;
		}
		buf = dbuf;
		buflen = val_len;
	}

	if ((valueretrieval & PHP_RS_SNMP_VALUE_PLAIN) && val_len > buflen) {
		dbuf = (char *)malloc((size_t)val_len + 1);
		if (!dbuf) {
			return;
		}
		buf = dbuf;
		buflen = val_len;
	}

	if (valueretrieval & PHP_RS_SNMP_VALUE_PLAIN) {
		*buf = 0;
		switch (vars->type) {
		case ASN_BIT_STR:
			out->bytes = (const char *)vars->val.bitstring;
			out->len = vars->val_len;
			break;
		case ASN_OCTET_STR:
		case ASN_OPAQUE:
			out->bytes = (const char *)vars->val.string;
			out->len = vars->val_len;
			break;
		case ASN_NULL:
			out->kind = PHP_RS_SNMP_VAL_NULL;
			out->bytes = NULL;
			out->len = 0;
			break;
		case ASN_OBJECT_ID:
			snprint_objid(buf, buflen, vars->val.objid, vars->val_len / sizeof(oid));
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_IPADDRESS:
			snprintf(
				buf,
				(size_t)buflen,
				"%d.%d.%d.%d",
				(vars->val.string)[0],
				(vars->val.string)[1],
				(vars->val.string)[2],
				(vars->val.string)[3]);
			buf[buflen] = 0;
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_COUNTER:
		case ASN_GAUGE:
		case ASN_TIMETICKS:
		case ASN_UINTEGER:
			snprintf(buf, (size_t)buflen, "%lu", (unsigned long)(*vars->val.integer));
			buf[buflen] = 0;
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_INTEGER:
			snprintf(buf, (size_t)buflen, "%ld", (long)(*vars->val.integer));
			buf[buflen] = 0;
			out->bytes = buf;
			out->len = strlen(buf);
			break;
#if defined(NETSNMP_WITH_OPAQUE_SPECIAL_TYPES) || defined(OPAQUE_SPECIAL_TYPES)
		case ASN_OPAQUE_FLOAT:
			snprintf(buf, (size_t)buflen, "%f", *vars->val.floatVal);
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_OPAQUE_DOUBLE:
			snprintf(buf, (size_t)buflen, "%f", *vars->val.doubleVal);
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_OPAQUE_I64:
			printI64(buf, vars->val.counter64);
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		case ASN_OPAQUE_U64:
#endif
		case ASN_COUNTER64:
			printU64(buf, vars->val.counter64);
			out->bytes = buf;
			out->len = strlen(buf);
			break;
		default:
			out->bytes = "Unknown value type";
			out->len = strlen(out->bytes);
			break;
		}
	} else {
		out->bytes = buf;
		out->len = strlen(buf);
	}

	if (valueretrieval & PHP_RS_SNMP_VALUE_OBJECT) {
		out->kind = PHP_RS_SNMP_VAL_OBJECT;
	}

	if (dbuf) {
		/* If plain mode pointed into vars, don't free; only free when buf==dbuf and we own content copied into dbuf for library/OID/number paths */
		if (out->bytes == dbuf || (!(valueretrieval & PHP_RS_SNMP_VALUE_PLAIN) && out->bytes == dbuf)) {
			*owned = dbuf;
		} else if (
			(valueretrieval & PHP_RS_SNMP_VALUE_PLAIN)
			&& out->kind == PHP_RS_SNMP_VAL_STR
			&& out->bytes == dbuf) {
			*owned = dbuf;
		} else if (!(valueretrieval & PHP_RS_SNMP_VALUE_PLAIN)) {
			*owned = dbuf;
		} else {
			/* bit/octet pointed at vars; free unused dbuf */
			if (out->bytes != dbuf) {
				free(dbuf);
			} else {
				*owned = dbuf;
			}
		}
	}
}

int php_rs_snmp_internal(
	PhpRsSnmpSession *session,
	int st,
	PhpRsSnmpQuery *objid_query,
	PhpRsSnmpWarnFn warn,
	PhpRsSnmpErrnoFn errno_cb,
	PhpRsSnmpResultFn result_cb,
	void *ctx)
{
	struct snmp_session *ss;
	struct snmp_pdu *pdu = NULL, *response = NULL;
	struct variable_list *vars;
	oid root[MAX_NAME_LEN];
	size_t rootlen = 0;
	int status, count, found;
	char buf[2048];
	char buf2[2048];
	int keepwalking = 1;
	char *err;
	int snmp_errno;
	int have_array = 0;
	int ok = 0;

	if (errno_cb) {
		errno_cb(ctx, PHP_RS_SNMP_ERRNO_NOERROR, "");
	}
	if (result_cb) {
		result_cb(ctx, PHP_RS_SNMP_RES_FALSE, NULL, NULL);
	}

	if (st & PHP_RS_SNMP_CMD_WALK) {
		memcpy(root, objid_query->vars[0].name, objid_query->vars[0].name_length * sizeof(oid));
		rootlen = objid_query->vars[0].name_length;
		objid_query->offset = objid_query->count;
	}

	if ((ss = snmp_open(session)) == NULL) {
		snmp_error(session, NULL, NULL, &err);
		snprintf(buf, sizeof(buf), "Could not open snmp connection: %s", err);
		free(err);
		if (warn) {
			warn(ctx, buf);
		}
		return 0;
	}

	if ((st & PHP_RS_SNMP_CMD_SET) && objid_query->count > objid_query->step) {
		if (errno_cb) {
			errno_cb(
				ctx,
				PHP_RS_SNMP_ERRNO_MULTIPLE_SET_QUERIES,
				"Cannot fit all OIDs for SET query into one packet, using multiple queries");
		}
	}

	while (keepwalking) {
		keepwalking = 0;
		if (st & PHP_RS_SNMP_CMD_WALK) {
			if (session->version == SNMP_VERSION_1) {
				pdu = snmp_pdu_create(SNMP_MSG_GETNEXT);
			} else {
				pdu = snmp_pdu_create(SNMP_MSG_GETBULK);
				pdu->non_repeaters = objid_query->non_reps;
				pdu->max_repetitions = objid_query->max_reps;
			}
			snmp_add_null_var(pdu, objid_query->vars[0].name, objid_query->vars[0].name_length);
		} else {
			if (st & PHP_RS_SNMP_CMD_GET) {
				pdu = snmp_pdu_create(SNMP_MSG_GET);
			} else if (st & PHP_RS_SNMP_CMD_GETNEXT) {
				pdu = snmp_pdu_create(SNMP_MSG_GETNEXT);
			} else if (st & PHP_RS_SNMP_CMD_SET) {
				pdu = snmp_pdu_create(SNMP_MSG_SET);
			} else {
				snmp_close(ss);
				if (warn) {
					warn(ctx, "Unknown SNMP command (internals)");
				}
				return 0;
			}
			for (count = 0;
				 objid_query->offset < objid_query->count && count < objid_query->step;
				 objid_query->offset++, count++) {
				if (st & PHP_RS_SNMP_CMD_SET) {
					if ((snmp_errno = snmp_add_var(
							 pdu,
							 objid_query->vars[objid_query->offset].name,
							 objid_query->vars[objid_query->offset].name_length,
							 objid_query->vars[objid_query->offset].type,
							 objid_query->vars[objid_query->offset].value))) {
						snprint_objid(
							buf,
							sizeof(buf),
							objid_query->vars[objid_query->offset].name,
							objid_query->vars[objid_query->offset].name_length);
						snprintf(
							buf2,
							sizeof(buf2),
							"Could not add variable: OID='%s' type='%c' value='%s': %s",
							buf,
							objid_query->vars[objid_query->offset].type,
							objid_query->vars[objid_query->offset].value,
							snmp_api_errstring(snmp_errno));
						if (errno_cb) {
							errno_cb(ctx, PHP_RS_SNMP_ERRNO_OID_PARSING_ERROR, buf2);
						}
						snmp_free_pdu(pdu);
						snmp_close(ss);
						return 0;
					}
				} else {
					snmp_add_null_var(
						pdu,
						objid_query->vars[objid_query->offset].name,
						objid_query->vars[objid_query->offset].name_length);
				}
			}
			if (pdu->variables == NULL) {
				snmp_free_pdu(pdu);
				snmp_close(ss);
				return 0;
			}
		}

	retry:
		status = snmp_synch_response(ss, pdu, &response);
		if (status == STAT_SUCCESS) {
			if (response->errstat == SNMP_ERR_NOERROR) {
				if (st & PHP_RS_SNMP_CMD_SET) {
					if (objid_query->offset < objid_query->count) {
						keepwalking = 1;
						snmp_free_pdu(response);
						response = NULL;
						continue;
					}
					snmp_free_pdu(response);
					snmp_close(ss);
					if (result_cb) {
						result_cb(ctx, PHP_RS_SNMP_RES_TRUE, NULL, NULL);
					}
					return 1;
				}
				for (vars = response->variables; vars; vars = vars->next_variable) {
					if (vars->type == SNMP_ENDOFMIBVIEW || vars->type == SNMP_NOSUCHOBJECT
						|| vars->type == SNMP_NOSUCHINSTANCE) {
						if ((st & PHP_RS_SNMP_CMD_WALK) && have_array) {
							break;
						}
						snprint_objid(buf, sizeof(buf), vars->name, vars->name_length);
						snprint_value(buf2, sizeof(buf2), vars->name, vars->name_length, vars);
						{
							char msg[4200];
							snprintf(msg, sizeof(msg), "Error in packet at '%s': %s", buf, buf2);
							if (errno_cb) {
								errno_cb(ctx, PHP_RS_SNMP_ERRNO_ERROR_IN_REPLY, msg);
							}
						}
						continue;
					}

					if ((st & PHP_RS_SNMP_CMD_WALK)
						&& (vars->name_length < rootlen
							|| memcmp(root, vars->name, rootlen * sizeof(oid)))) {
						if (have_array) {
							keepwalking = 0;
						} else {
							st |= PHP_RS_SNMP_CMD_GET;
							st ^= PHP_RS_SNMP_CMD_WALK;
							objid_query->offset = 0;
							keepwalking = 1;
						}
						break;
					}

					{
						PhpRsSnmpValue snmpval;
						char *owned = NULL;
						int probe_len = (int)vars->val_len;
						if ((objid_query->valueretrieval & PHP_RS_SNMP_VALUE_PLAIN) == 0) {
							char tbuf[512];
							int tlen = (int)sizeof(tbuf) - 1;
							char *tptr = tbuf;
							char *tdyn = NULL;
							while (1) {
								*tptr = 0;
								if (snprint_value(tptr, tlen, vars->name, vars->name_length, vars)
									!= -1) {
									break;
								}
								if (probe_len > 512 * 1024) {
									if (warn) {
										warn(
											ctx,
											"snprint_value() asks for a buffer more than 512k, Net-SNMP bug?");
									}
									break;
								}
								probe_len *= 2;
								tdyn = (char *)realloc(tdyn == tptr ? tdyn : NULL, (size_t)probe_len + 1);
								if (!tdyn) {
									break;
								}
								tptr = tdyn;
								tlen = probe_len;
							}
							free(tdyn);
						}
						php_rs_snmp_getvalue(vars, objid_query->valueretrieval, &snmpval, &owned);

						if (objid_query->array_output) {
							have_array = 1;
							ok = 1;
							if (st & PHP_RS_SNMP_NUMERIC_KEYS) {
								if (result_cb) {
									result_cb(ctx, PHP_RS_SNMP_RES_ARRAY_PUSH, NULL, &snmpval);
								}
							} else if (
								(st & PHP_RS_SNMP_ORIGINAL_NAMES_AS_KEYS)
								&& (st & PHP_RS_SNMP_CMD_GET)) {
								found = 0;
								for (count = 0; count < objid_query->count; count++) {
									if (objid_query->vars[count].name_length == vars->name_length
										&& snmp_oid_compare(
											   objid_query->vars[count].name,
											   objid_query->vars[count].name_length,
											   vars->name,
											   vars->name_length)
											== 0) {
										found = 1;
										objid_query->vars[count].name_length = 0;
										break;
									}
								}
								if (found) {
									if (result_cb) {
										result_cb(
											ctx,
											PHP_RS_SNMP_RES_ARRAY_ASSOC,
											objid_query->vars[count].oid,
											&snmpval);
									}
								} else {
									snprint_objid(buf2, sizeof(buf2), vars->name, vars->name_length);
									snprintf(buf, sizeof(buf), "Could not find original OID name for '%s'", buf2);
									if (warn) {
										warn(ctx, buf);
									}
								}
							} else if (
								(st & PHP_RS_SNMP_USE_SUFFIX_AS_KEYS) && (st & PHP_RS_SNMP_CMD_WALK)) {
								snprint_objid(buf2, sizeof(buf2), vars->name, vars->name_length);
								if (rootlen <= vars->name_length
									&& snmp_oid_compare(root, rootlen, vars->name, rootlen) == 0) {
									buf2[0] = '\0';
									count = (int)rootlen;
									while (count < (int)vars->name_length) {
										snprintf(buf, sizeof(buf), "%lu.", (unsigned long)vars->name[count]);
										strcat(buf2, buf);
										count++;
									}
									buf2[strlen(buf2) - 1] = '\0';
								}
								if (result_cb) {
									result_cb(ctx, PHP_RS_SNMP_RES_ARRAY_ASSOC, buf2, &snmpval);
								}
							} else {
								snprint_objid(buf2, sizeof(buf2), vars->name, vars->name_length);
								if (result_cb) {
									result_cb(ctx, PHP_RS_SNMP_RES_ARRAY_ASSOC, buf2, &snmpval);
								}
							}
						} else {
							ok = 1;
							if (result_cb) {
								result_cb(ctx, PHP_RS_SNMP_RES_SCALAR, NULL, &snmpval);
							}
							free(owned);
							break;
						}
						free(owned);
					}

					if (st & PHP_RS_SNMP_CMD_WALK) {
						if (objid_query->oid_increasing_check
							&& snmp_oid_compare(
								   objid_query->vars[0].name,
								   objid_query->vars[0].name_length,
								   vars->name,
								   vars->name_length)
								>= 0) {
							snprint_objid(buf2, sizeof(buf2), vars->name, vars->name_length);
							snprintf(buf, sizeof(buf), "Error: OID not increasing: %s", buf2);
							if (errno_cb) {
								errno_cb(ctx, PHP_RS_SNMP_ERRNO_OID_NOT_INCREASING, buf);
							}
							keepwalking = 0;
						} else {
							memcpy(
								objid_query->vars[0].name,
								vars->name,
								vars->name_length * sizeof(oid));
							objid_query->vars[0].name_length = vars->name_length;
							keepwalking = 1;
						}
					}
				}
				if (objid_query->offset < objid_query->count) {
					keepwalking = 1;
				}
			} else {
				if (st & PHP_RS_SNMP_CMD_WALK && response->errstat == SNMP_ERR_TOOBIG
					&& objid_query->max_reps > 1) {
					objid_query->max_reps /= 2;
					snmp_free_pdu(response);
					response = NULL;
					keepwalking = 1;
					continue;
				}
				if (!(st & PHP_RS_SNMP_CMD_WALK) || response->errstat != SNMP_ERR_NOSUCHNAME
					|| !have_array) {
					for (count = 1, vars = response->variables;
						 vars && count != response->errindex;
						 vars = vars->next_variable, count++)
						;

					if (st & (PHP_RS_SNMP_CMD_GET | PHP_RS_SNMP_CMD_GETNEXT)
						&& response->errstat == SNMP_ERR_TOOBIG && objid_query->step > 1) {
						objid_query->offset =
							((objid_query->offset > objid_query->step)
								 ? (objid_query->offset - objid_query->step)
								 : 0);
						objid_query->step /= 2;
						snmp_free_pdu(response);
						response = NULL;
						keepwalking = 1;
						continue;
					}
					if (vars) {
						snprint_objid(buf, sizeof(buf), vars->name, vars->name_length);
						snprintf(
							buf2,
							sizeof(buf2),
							"Error in packet at '%s': %s",
							buf,
							snmp_errstring(response->errstat));
						if (errno_cb) {
							errno_cb(ctx, PHP_RS_SNMP_ERRNO_ERROR_IN_REPLY, buf2);
						}
					} else {
						snprintf(
							buf2,
							sizeof(buf2),
							"Error in packet at %u object_id: %s",
							response->errindex,
							snmp_errstring(response->errstat));
						if (errno_cb) {
							errno_cb(ctx, PHP_RS_SNMP_ERRNO_ERROR_IN_REPLY, buf2);
						}
					}
					if (st & (PHP_RS_SNMP_CMD_GET | PHP_RS_SNMP_CMD_GETNEXT)) {
						if ((pdu = snmp_fix_pdu(
								 response,
								 ((st & PHP_RS_SNMP_CMD_GET) ? SNMP_MSG_GET : SNMP_MSG_GETNEXT)))
							!= NULL) {
							snmp_free_pdu(response);
							response = NULL;
							goto retry;
						}
					}
					snmp_free_pdu(response);
					snmp_close(ss);
					return 0;
				}
			}
		} else if (status == STAT_TIMEOUT) {
			snprintf(buf, sizeof(buf), "No response from %s", session->peername);
			if (errno_cb) {
				errno_cb(ctx, PHP_RS_SNMP_ERRNO_TIMEOUT, buf);
			}
			snmp_close(ss);
			return 0;
		} else {
			snmp_error(ss, NULL, NULL, &err);
			snprintf(buf, sizeof(buf), "Fatal error: %s", err);
			free(err);
			if (errno_cb) {
				errno_cb(ctx, PHP_RS_SNMP_ERRNO_GENERIC, buf);
			}
			snmp_close(ss);
			return 0;
		}
		if (response) {
			snmp_free_pdu(response);
			response = NULL;
		}
	}
	snmp_close(ss);
	return ok || have_array;
}

int php_rs_snmp_read_mib(const char *filename, char *errbuf, size_t errbuf_len)
{
	if (!read_mib(filename)) {
		if (errbuf && errbuf_len) {
			snprintf(errbuf, errbuf_len, "%s", strerror(errno));
		}
		return 0;
	}
	return 1;
}
