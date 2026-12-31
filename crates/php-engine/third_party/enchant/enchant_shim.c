/* Thin wrappers over enchant-2 so the Rust FFI can stay on opaque pointers. */

#include <enchant.h>
#include <stdlib.h>
#include <string.h>

const char *phprs_enchant_get_version(void)
{
	return enchant_get_version();
}

EnchantBroker *phprs_enchant_broker_init(void)
{
	return enchant_broker_init();
}

void phprs_enchant_broker_free(EnchantBroker *broker)
{
	if (broker) {
		enchant_broker_free(broker);
	}
}

const char *phprs_enchant_broker_get_error(EnchantBroker *broker)
{
	return broker ? enchant_broker_get_error(broker) : NULL;
}

EnchantDict *phprs_enchant_broker_request_dict(EnchantBroker *broker, const char *tag)
{
	return enchant_broker_request_dict(broker, tag);
}

EnchantDict *phprs_enchant_broker_request_pwl_dict(EnchantBroker *broker, const char *pwl)
{
	return enchant_broker_request_pwl_dict(broker, pwl);
}

void phprs_enchant_broker_free_dict(EnchantBroker *broker, EnchantDict *dict)
{
	if (broker && dict) {
		enchant_broker_free_dict(broker, dict);
	}
}

int phprs_enchant_broker_dict_exists(EnchantBroker *broker, const char *tag)
{
	return enchant_broker_dict_exists(broker, tag);
}

void phprs_enchant_broker_set_ordering(EnchantBroker *broker, const char *tag, const char *ordering)
{
	enchant_broker_set_ordering(broker, tag, ordering);
}

typedef void (*phprs_enchant_describe_fn)(const char *name, const char *desc, const char *file, void *ud);
typedef void (*phprs_enchant_list_fn)(const char *lang, const char *name, const char *desc, const char *file, void *ud);
typedef void (*phprs_enchant_dict_desc_fn)(const char *lang, const char *name, const char *desc, const char *file, void *ud);

static void describe_cb(const char * const name, const char * const desc, const char * const file, void *ud)
{
	void **pack = (void **)ud;
	phprs_enchant_describe_fn cb = (phprs_enchant_describe_fn)pack[0];
	cb(name, desc, file, pack[1]);
}

void phprs_enchant_broker_describe(EnchantBroker *broker, phprs_enchant_describe_fn cb, void *ud)
{
	void *pack[2];
	pack[0] = (void *)cb;
	pack[1] = ud;
	enchant_broker_describe(broker, describe_cb, pack);
}

static void list_cb(const char * const lang, const char * const name, const char * const desc, const char * const file, void *ud)
{
	void **pack = (void **)ud;
	phprs_enchant_list_fn cb = (phprs_enchant_list_fn)pack[0];
	cb(lang, name, desc, file, pack[1]);
}

void phprs_enchant_broker_list_dicts(EnchantBroker *broker, phprs_enchant_list_fn cb, void *ud)
{
	void *pack[2];
	pack[0] = (void *)cb;
	pack[1] = ud;
	enchant_broker_list_dicts(broker, list_cb, pack);
}

int phprs_enchant_dict_check(EnchantDict *dict, const char *word, ssize_t len)
{
	return enchant_dict_check(dict, word, len);
}

char **phprs_enchant_dict_suggest(EnchantDict *dict, const char *word, ssize_t len, size_t *n)
{
	return enchant_dict_suggest(dict, word, len, n);
}

void phprs_enchant_dict_free_string_list(EnchantDict *dict, char **list)
{
	enchant_dict_free_string_list(dict, list);
}

void phprs_enchant_dict_add(EnchantDict *dict, const char *word, ssize_t len)
{
	enchant_dict_add(dict, word, len);
}

void phprs_enchant_dict_remove(EnchantDict *dict, const char *word, ssize_t len)
{
	enchant_dict_remove(dict, word, len);
}

void phprs_enchant_dict_add_to_session(EnchantDict *dict, const char *word, ssize_t len)
{
	enchant_dict_add_to_session(dict, word, len);
}

void phprs_enchant_dict_remove_from_session(EnchantDict *dict, const char *word, ssize_t len)
{
	enchant_dict_remove_from_session(dict, word, len);
}

int phprs_enchant_dict_is_added(EnchantDict *dict, const char *word, ssize_t len)
{
	return enchant_dict_is_added(dict, word, len);
}

void phprs_enchant_dict_store_replacement(EnchantDict *dict, const char *mis, ssize_t mis_len, const char *cor, ssize_t cor_len)
{
	enchant_dict_store_replacement(dict, mis, mis_len, cor, cor_len);
}

const char *phprs_enchant_dict_get_error(EnchantDict *dict)
{
	return dict ? enchant_dict_get_error(dict) : NULL;
}

static void dict_desc_cb(const char * const lang, const char * const name, const char * const desc, const char * const file, void *ud)
{
	void **pack = (void **)ud;
	phprs_enchant_dict_desc_fn cb = (phprs_enchant_dict_desc_fn)pack[0];
	cb(lang, name, desc, file, pack[1]);
}

void phprs_enchant_dict_describe(EnchantDict *dict, phprs_enchant_dict_desc_fn cb, void *ud)
{
	void *pack[2];
	pack[0] = (void *)cb;
	pack[1] = ud;
	enchant_dict_describe(dict, dict_desc_cb, pack);
}
