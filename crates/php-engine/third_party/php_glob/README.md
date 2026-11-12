# PHP bundled glob

`php_glob.c`, `php_glob.h`, and `charclass.h` are unmodified copies from
php-src commit `50207d1f5ad` (PHP 8.5.14-dev), `main/`. Their license notices
are retained in the files. Update all three from the same source revision.

The POSIX compatibility headers provide only stat types and libc aliases;
this does not link Zend. Allocation and cleanup remain in upstream C. The shim
owns the complete `php_glob_t`, so Rust never duplicates its platform ABI.

PHP 8.5.14 uses this implementation by default. Darwin libc glob differs in
bracket negation, and replacing just `^` patterns would leave the rest of the
glob contract dependent on libc. Reusing the upstream implementation preserves
brace expansion, character classes, flags, ordering, and error codes together.
