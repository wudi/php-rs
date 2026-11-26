#include <php-rs/extension.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <stdatomic.h>
#ifndef ABI_VERSION
#define ABI_VERSION PHPRS_ABI_VERSION
#endif
#ifndef MODULE_FLAGS
#define MODULE_FLAGS PHPRS_THREAD_SAFE
#endif
#ifndef EVENT_FILE
#define EVENT_FILE ""
#endif
static const phprs_api *api;
static const phprs_bytes owner=PHPRS_BYTES("native_demo");
#define TRY(call) do { phprs_status s=(call); if(s!=PHPRS_OK)return s; } while(0)
#define BYTES(s) ((phprs_bytes)PHPRS_BYTES(s))
typedef struct { atomic_llong calls, freed, nullable; } shared;
typedef struct { int64_t calls, ini_length; phprs_ref callback; phprs_env previous_env; phprs_value previous_value; } local;
typedef struct { int64_t value; shared *shared; } counter;
static void event(const char *text) { if(EVENT_FILE[0]) { FILE *f=fopen(EVENT_FILE,"a"); if(f){ fputs(text,f); fputc('\n',f); fclose(f); } } }
static phprs_status process_init(phprs_env env,void **out) {
    (void)env; shared *data=calloc(1,sizeof(*data)); if(!data)return PHPRS_HOST_FAILURE;
    atomic_init(&data->calls,0); atomic_init(&data->freed,0); atomic_init(&data->nullable,0); *out=data; event("process init");
#ifdef FAIL_PROCESS
    return PHPRS_REJECTED;
#else
    return PHPRS_OK;
#endif
}
static void process_free(void *data) { event("process free"); free(data); }
static phprs_status request_init(phprs_env env,void **out) {
    (void)env; *out=calloc(1,sizeof(local)); if(!*out)return PHPRS_HOST_FAILURE; event("request init");
#ifdef FAIL_REQUEST
    return PHPRS_REJECTED;
#else
    phprs_value value; phprs_bytes bytes; TRY(api->get_ini(env,BYTES("native_demo.prefix"),&value)); TRY(api->get_bytes(env,value,&bytes)); ((local*)*out)->ini_length=(int64_t)bytes.len;
#ifdef REQUEST_INIT_CALL
    phprs_value callable, result; int64_t count;
    TRY(api->make_bytes(env,BYTES("NativeDemo\\next"),&callable));
    TRY(api->call(env,callable,0,&result)); TRY(api->get_int(env,result,&count));
    if(count!=1)return PHPRS_HOST_FAILURE;
#endif
    return PHPRS_OK;
#endif
}
static void request_free(void *data) { event("request free"); free(data); }
static phprs_status request_shutdown(phprs_env env) { (void)env; event("request shutdown"); return PHPRS_OK; }
static phprs_status post_shutdown(phprs_env env) { (void)env; event("post shutdown"); return PHPRS_OK; }
static phprs_status return_int(phprs_env env,int64_t value) { phprs_value out; TRY(api->make_int(env,value,&out)); return api->set_return(env,out); }
static phprs_status next(phprs_env env) {
    void *p,*r; TRY(api->module_data(env,owner,0,&p)); TRY(api->module_data(env,owner,1,&r));
    atomic_fetch_add(&((shared*)p)->calls,1); return return_int(env,++((local*)r)->calls);
}
static phprs_status total(phprs_env env) { void *p; TRY(api->module_data(env,owner,0,&p)); return return_int(env,atomic_load(&((shared*)p)->calls)); }
static phprs_status binary(phprs_env env) { phprs_value value; static const uint8_t bytes[]={'a',0,255}; TRY(api->make_bytes(env,(phprs_bytes){bytes,3},&value)); return api->set_return(env,value); }
static phprs_status keep(phprs_env env) {
    void *r; phprs_value value; TRY(api->module_data(env,owner,1,&r)); local *data=r;
    if(data->callback)TRY(api->retained_release(env,data->callback));
    TRY(api->get_arg(env,0,&value)); return api->retain(env,value,&data->callback);
}
static phprs_status clear(phprs_env env) {
    void *r; TRY(api->module_data(env,owner,1,&r)); local *data=r;
    if(data->callback) { phprs_ref ref=data->callback; data->callback=0; TRY(api->retained_release(env,ref)); }
    return PHPRS_OK;
}
static phprs_status fire(phprs_env env) {
    void *r; phprs_value callback,args,result; TRY(api->module_data(env,owner,1,&r));
    TRY(api->retained_get(env,((local*)r)->callback,&callback)); TRY(api->get_arg(env,0,&args));
    TRY(api->call(env,callback,args,&result)); return api->set_return(env,result);
}
static phprs_status stale(phprs_env env) {
    void *r; phprs_value value; int64_t ignored; TRY(api->module_data(env,owner,1,&r)); local *data=r;
    if(data->previous_env) {
        if(api->get_int(data->previous_env,data->previous_value,&ignored)!=PHPRS_INVALID_CONTEXT)return PHPRS_HOST_FAILURE;
        if(api->get_int(env,data->previous_value,&ignored)!=PHPRS_INVALID_HANDLE)return PHPRS_HOST_FAILURE;
    }
    TRY(api->make_int(env,42,&value)); data->previous_env=env; data->previous_value=value; return api->set_return(env,value);
}
static phprs_status assign(phprs_env env) { phprs_value target,value; TRY(api->get_arg(env,0,&target)); TRY(api->get_arg(env,1,&value)); return api->ref_set(env,target,value); }
static phprs_status raise_error(phprs_env env) { return api->throw_error(env,BYTES("RuntimeException"),BYTES("native\0message")); }
static phprs_status rethrow(phprs_env env) { phprs_value value; TRY(api->get_arg(env,0,&value)); return api->exception_throw(env,value); }
static phprs_status catch_error(phprs_env env) {
    phprs_value callback,result,exception; uint32_t kind; TRY(api->get_arg(env,0,&callback));
    if(api->call(env,callback,0,&result)!=PHPRS_EXCEPTION)return PHPRS_HOST_FAILURE;
    TRY(api->exception_get(env,&exception)); TRY(api->value_kind(env,exception,&kind)); if(kind!=PHPRS_OBJECT)return PHPRS_HOST_FAILURE;
    TRY(api->exception_clear(env)); TRY(api->make_bytes(env,BYTES("caught"),&result)); return api->set_return(env,result);
}
static void *allocate(void *p,void *r) { (void)r; counter *c=calloc(1,sizeof(*c)); if(c)c->shared=p; return c; }
static void finalize(void *p) { counter *c=p; if(c) { event("resource free"); atomic_fetch_add(&c->shared->freed,1); free(c); } }
static void *clone_counter(void *p) { counter *copy=malloc(sizeof(*copy)); if(copy)*copy=*(counter*)p; return copy; }
static void *clone_double(void *p) { counter *copy=clone_counter(p); if(copy)copy->value*=2; return copy; }
static phprs_status self(phprs_env env,counter **out) { phprs_value object; void *p; TRY(api->get_this(env,&object)); TRY(api->resource_get(env,object,&p)); if(!p)return PHPRS_HOST_FAILURE; *out=p; return PHPRS_OK; }
static phprs_status construct(phprs_env env) { counter *c; phprs_value value; TRY(self(env,&c)); TRY(api->get_arg(env,0,&value)); return api->get_int(env,value,&c->value); }
static phprs_status increment(phprs_env env) { counter *c; phprs_value value; int64_t amount; TRY(self(env,&c)); TRY(api->get_arg(env,0,&value)); TRY(api->get_int(env,value,&amount)); c->value+=amount; return return_int(env,c->value); }
static phprs_status step_reference(phprs_env env) { phprs_value argument,value; int64_t number; TRY(api->get_arg(env,0,&argument)); TRY(api->get_int(env,argument,&number)); TRY(api->make_int(env,number+1,&value)); TRY(api->ref_set(env,argument,value)); return api->set_return(env,value); }
static phprs_status link_value(phprs_env env) { phprs_value object,value; TRY(api->get_this(env,&object)); TRY(api->get_arg(env,0,&value)); return api->resource_value_set(env,object,0,value); }
static phprs_status linked(phprs_env env) { phprs_value object,value; TRY(api->get_this(env,&object)); phprs_status status=api->resource_value_get(env,object,0,&value); if(status==PHPRS_NOT_FOUND)TRY(api->make_null(env,&value)); else if(status!=PHPRS_OK)return status; return api->set_return(env,value); }
static phprs_status freed(phprs_env env) { void *p; TRY(api->module_data(env,owner,0,&p)); return return_int(env,atomic_load(&((shared*)p)->freed)); }
static phprs_status make_object(phprs_env env) { phprs_value name,args,result; phprs_bytes bytes; TRY(api->get_arg(env,0,&name)); TRY(api->get_bytes(env,name,&bytes)); TRY(api->get_arg(env,1,&args)); TRY(api->object_new(env,bytes,args,&result)); return api->set_return(env,result); }
static phprs_status property(phprs_env env) { phprs_value object,value,out; TRY(api->get_arg(env,0,&object)); TRY(api->get_arg(env,1,&value)); TRY(api->property_set(env,object,BYTES("value"),value)); TRY(api->property_get(env,object,BYTES("value"),&out)); return api->set_return(env,out); }
static phprs_status attach(phprs_env env) { phprs_value object,value; void *p; TRY(api->module_data(env,owner,0,&p)); TRY(api->get_arg(env,0,&object)); TRY(api->get_arg(env,1,&value)); counter *c=allocate(p,NULL); if(!c)return PHPRS_HOST_FAILURE; phprs_status status=api->resource_attach(env,object,c,finalize); if(status!=PHPRS_OK){free(c);return status;} return api->resource_value_set(env,object,0,value); }
static phprs_status array_ops(phprs_env env) {
    phprs_value array,key,value,result; size_t len; TRY(api->array_new(env,&array));
    TRY(api->make_bytes(env,BYTES("a\0b"),&key)); TRY(api->make_int(env,7,&value)); TRY(api->array_set(env,array,key,value));
    TRY(api->array_get(env,array,key,&result)); TRY(api->array_push(env,array,result)); TRY(api->array_len(env,array,&len)); if(len!=2)return PHPRS_HOST_FAILURE;
    TRY(api->release_value(env,result)); if(api->set_return(env,result)!=PHPRS_INVALID_HANDLE)return PHPRS_HOST_FAILURE;
    return api->set_return(env,array);
}
static phprs_status factory(phprs_env env) { phprs_value object,value; void *data; TRY(api->object_allocate(env,BYTES("NativeDemo\\FactoryCounter"),&object)); TRY(api->resource_get(env,object,&data)); TRY(api->get_arg(env,0,&value)); TRY(api->get_int(env,value,&((counter*)data)->value)); return api->set_return(env,object); }
static phprs_status write_bytes(phprs_env env) { phprs_value value; phprs_bytes bytes; TRY(api->get_arg(env,0,&value)); TRY(api->get_bytes(env,value,&bytes)); return api->write_output(env,bytes); }
static phprs_status argc_value(phprs_env env) { uint32_t count; TRY(api->get_arg_count(env,&count)); return return_int(env,count); }
static phprs_status after_callback(phprs_env env) {
    phprs_value callback,before,tail,called,after,tail_after,array,count_value;
    uint32_t count;
    TRY(api->get_arg(env,0,&callback)); TRY(api->get_arg(env,1,&before)); TRY(api->get_arg(env,2,&tail));
    TRY(api->call(env,callback,0,&called));
    TRY(api->get_arg_count(env,&count)); TRY(api->get_arg(env,1,&after)); TRY(api->get_arg(env,2,&tail_after));
    TRY(api->array_new(env,&array)); TRY(api->make_int(env,count,&count_value));
    TRY(api->array_push(env,array,count_value)); TRY(api->array_push(env,array,before));
    TRY(api->array_push(env,array,after)); TRY(api->array_push(env,array,tail));
    TRY(api->array_push(env,array,tail_after)); TRY(api->array_push(env,array,called));
    return api->set_return(env,array);
}
static phprs_status scalar_values(phprs_env env) { phprs_value array,value; uint32_t boolean,kind; double floating; TRY(api->array_new(env,&array)); TRY(api->make_bool(env,1,&value)); TRY(api->get_bool(env,value,&boolean)); if(boolean!=1)return PHPRS_HOST_FAILURE; TRY(api->array_push(env,array,value)); TRY(api->make_float(env,3.5,&value)); TRY(api->get_float(env,value,&floating)); if(floating!=3.5)return PHPRS_HOST_FAILURE; TRY(api->array_push(env,array,value)); TRY(api->make_null(env,&value)); TRY(api->value_kind(env,value,&kind)); if(kind!=PHPRS_NULL)return PHPRS_HOST_FAILURE; TRY(api->array_push(env,array,value)); return api->set_return(env,array); }
static phprs_status nullable_modify(phprs_env env,phprs_bytes value,uint32_t stage) { (void)stage; void *p; TRY(api->module_data(env,owner,0,&p)); atomic_store(&((shared*)p)->nullable,value.data?2:1); return PHPRS_OK; }
static phprs_status nullable_state(phprs_env env) { void *p; TRY(api->module_data(env,owner,0,&p)); return return_int(env,atomic_load(&((shared*)p)->nullable)); }
static phprs_status config_length(phprs_env env) { void *r; TRY(api->module_data(env,owner,1,&r)); return return_int(env,((local*)r)->ini_length); }
static phprs_status ini_modify(phprs_env env,phprs_bytes value,uint32_t stage) { (void)stage; if(value.len==6&&!memcmp(value.data,"reject",6))return PHPRS_REJECTED; void *r; if(api->module_data(env,owner,1,&r)==PHPRS_OK)((local*)r)->ini_length=(int64_t)value.len; return PHPRS_OK; }
#define FN(name,source,callback) {PHPRS_BYTES("NativeDemo\\" name),PHPRS_BYTES("namespace NativeDemo; " source),callback}
static const phprs_function functions[]={
 FN("factory","function factory(int $value = 1): FactoryCounter {}",factory),
 FN("after_callback","function after_callback(callable $callback, mixed &$value, mixed $tail, mixed ...$rest): array {}",after_callback),
 FN("write","function write(string $value): void {}",write_bytes),FN("argc","function argc(int $optional = 3): int {}",argc_value),FN("scalars","function scalars(): array {}",scalar_values),
 FN("config_length","function config_length(): int {}",config_length),
 FN("nullable","function nullable(): int {}",nullable_state),
 FN("next","function next(): int {}",next),FN("total","function total(): int {}",total),FN("binary","function binary(): string {}",binary),
 FN("keep","function keep(callable $callback): void {}",keep),FN("clear","function clear(): void {}",clear),FN("fire","function fire(array $arguments = []): mixed {}",fire),
 FN("stale","function stale(): int {}",stale),FN("assign","function assign(mixed &$target, mixed $value): void {}",assign),
 FN("rethrow","function rethrow(\\Throwable $error): void {}",rethrow),
 FN("raise","function raise(): void {}",raise_error),FN("caught","function caught(callable $callback): string {}",catch_error),
 FN("freed","function freed(): int {}",freed),FN("make","function make(string $class, array $arguments = []): object {}",make_object),
 FN("property","function property(object $object, mixed $value): mixed {}",property),FN("attach","function attach(object $object, mixed $value): void {}",attach),
 FN("arrays","function arrays(): array {}",array_ops),
};
static const phprs_method methods[]={
 {PHPRS_BYTES("__construct"),construct},{PHPRS_BYTES("increment"),increment},{PHPRS_BYTES("link"),link_value},{PHPRS_BYTES("linked"),linked},
};
static const phprs_method trait_methods[]={ {PHPRS_BYTES("step"),step_reference} };
static const phprs_class classes[]={
 { .name=PHPRS_BYTES("NativeDemo\\Adjust"),.declaration=PHPRS_BYTES("namespace NativeDemo; trait Adjust { public function step(int &$value): int {} }"),.methods=trait_methods,.method_count=1 },
 { .name=PHPRS_BYTES("NativeDemo\\Counter"),.declaration=PHPRS_BYTES("namespace NativeDemo; class Counter { public function __construct(int $value = 1) {} public function increment(int $amount = 1): int {} public function link(mixed $value): void {} public function linked(): mixed {} }"),
   .methods=methods,.method_count=4,.allocate=allocate,.finalize=finalize,.clone=clone_counter },
 { .name=PHPRS_BYTES("NativeDemo\\FactoryCounter"),.declaration=PHPRS_BYTES("namespace NativeDemo; class FactoryCounter extends Counter {}"),.flags=PHPRS_NO_NEW },
 { .name=PHPRS_BYTES("NativeDemo\\Derived"),.declaration=PHPRS_BYTES("namespace NativeDemo; class Derived extends Counter {}"),.clone=clone_double },
};
static const phprs_constant_item items[]={
 { .key_kind=2,.key=PHPRS_BYTES("binary"),.value={.kind=PHPRS_STRING,.as.bytes=PHPRS_BYTES("a\0\xff")} },
 { .key_kind=0,.value={.kind=PHPRS_INT,.as.integer=12} },
};
static const phprs_constant constants[]={
 { PHPRS_BYTES("NATIVE_CONFIG"), {.kind=PHPRS_ARRAY,.as.array={items,2}} },
};
static const phprs_ini ini[]={ {PHPRS_BYTES("native_demo.prefix"),PHPRS_BYTES("hello"),1,7,ini_modify}, {PHPRS_BYTES("native_demo.nullable"),{NULL,0},0,7,nullable_modify} };
#ifdef MISSING_DEPENDENCY
static const phprs_dependency dependencies[]={ {PHPRS_BYTES("not_installed"),PHPRS_REQUIRED} };
#endif
static const phprs_module module={
 .abi_version=ABI_VERSION,.struct_size=
#ifdef TRUNCATED_DESCRIPTOR
 8,
#else
 sizeof(phprs_module),
#endif
 .flags=MODULE_FLAGS,.name=PHPRS_BYTES("native_demo"),.version=PHPRS_BYTES("0.1.0"),
 .functions=functions,.function_count=sizeof(functions)/sizeof(functions[0]),.classes=classes,.class_count=sizeof(classes)/sizeof(classes[0]),
 .constants=constants,.constant_count=1,.ini=ini,.ini_count=sizeof(ini)/sizeof(ini[0]),
 .process_initialize=process_init,.process_finalize=process_free,.request_initialize=request_init,.request_finalize=request_free,
 .request_shutdown=request_shutdown,.post_shutdown=post_shutdown,
#ifdef MISSING_DEPENDENCY
 .dependencies=dependencies,.dependency_count=1,
#endif
};
const phprs_module *phprs_module_v1(const phprs_api *host){if(!host||host->abi_version!=1||host->struct_size<sizeof(phprs_api))return NULL;api=host;return &module;}
