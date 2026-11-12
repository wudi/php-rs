#pragma once
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#define PHPAPI
#define BEGIN_EXTERN_C()
#define END_EXTERN_C()
#define DEFAULT_SLASH '/'
#define IS_SLASH(c) ((c) == '/')
#define zend_strnlen strnlen
#define php_sys_stat stat
#define php_sys_lstat lstat
