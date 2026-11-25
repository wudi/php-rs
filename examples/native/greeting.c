#include <php-rs/extension.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
static const phprs_api *api;
static const phprs_bytes module_name = PHPRS_BYTES("native_greeting");
#define CHECK(operation) do { phprs_status s = (operation); if (s != PHPRS_OK) return s; } while (0)
typedef struct { atomic_llong calls; } process_data;
typedef struct { int64_t calls; } request_data;
static phprs_status process_initialize(phprs_env env, void **out) {
    (void)env;
    process_data *data = calloc(1, sizeof(*data));
    if (!data) return PHPRS_HOST_FAILURE;
    atomic_init(&data->calls, 0); *out = data; return PHPRS_OK;
}
static phprs_status request_initialize(phprs_env env, void **out) {
    (void)env;
    *out = calloc(1, sizeof(request_data));
    return *out ? PHPRS_OK : PHPRS_HOST_FAILURE;
}
static phprs_status greet(phprs_env env) {
    phprs_value argument, result;
    phprs_bytes name;
    void *persistent, *local;
    CHECK(api->get_arg(env, 0, &argument));
    CHECK(api->get_bytes(env, argument, &name));
    CHECK(api->module_data(env, module_name, 0, &persistent));
    CHECK(api->module_data(env, module_name, 1, &local));
    atomic_fetch_add(&((process_data *)persistent)->calls, 1);
    ++((request_data *)local)->calls;
    if (name.len > SIZE_MAX - 7) return PHPRS_INVALID_ARGUMENT;
    uint8_t *message = malloc(name.len + 7);
    if (!message) return PHPRS_HOST_FAILURE;
    memcpy(message, "Hello, ", 7); memcpy(message + 7, name.data, name.len);
    phprs_status status = api->make_bytes(env, (phprs_bytes){message, name.len + 7}, &result);
    free(message);
    if (status != PHPRS_OK) return status;
    return api->set_return(env, result);
}
static const phprs_function functions[] = {
    { PHPRS_BYTES("NativeGreeting\\greet"), PHPRS_BYTES("namespace NativeGreeting; function greet(string $name = 'world'): string {}"), greet },
};
static const phprs_module module = {
    .abi_version = PHPRS_ABI_VERSION, .struct_size = sizeof(phprs_module),
    .flags = PHPRS_THREAD_SAFE, .name = PHPRS_BYTES("native_greeting"), .version = PHPRS_BYTES("0.1.0"),
    .functions = functions, .function_count = sizeof(functions)/sizeof(functions[0]),
    .process_initialize = process_initialize, .process_finalize = free,
    .request_initialize = request_initialize, .request_finalize = free,
};
const phprs_module *phprs_module_v1(const phprs_api *host) {
    if (!host || host->abi_version != PHPRS_ABI_VERSION || host->struct_size < sizeof(phprs_api)) return NULL;
    api = host; return &module;
}
