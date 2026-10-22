<?php
// Builtin class constants and global constants declared as `@cvalue` in the
// stubs; their values come from the generated stub_consts.rs table.

// SPL
var_dump(ArrayIterator::STD_PROP_LIST, ArrayIterator::ARRAY_AS_PROPS);
var_dump(ArrayObject::STD_PROP_LIST, ArrayObject::ARRAY_AS_PROPS);
var_dump(RecursiveArrayIterator::CHILD_ARRAYS_ONLY);
var_dump(SplDoublyLinkedList::IT_MODE_LIFO, SplDoublyLinkedList::IT_MODE_FIFO);
var_dump(SplDoublyLinkedList::IT_MODE_DELETE, SplDoublyLinkedList::IT_MODE_KEEP);
var_dump(SplPriorityQueue::EXTR_DATA, SplPriorityQueue::EXTR_PRIORITY, SplPriorityQueue::EXTR_BOTH);
var_dump(SplFileObject::DROP_NEW_LINE, SplFileObject::READ_AHEAD);
var_dump(SplFileObject::SKIP_EMPTY, SplFileObject::READ_CSV);
var_dump(RecursiveIteratorIterator::LEAVES_ONLY, RecursiveIteratorIterator::SELF_FIRST);
var_dump(RecursiveIteratorIterator::CHILD_FIRST, RecursiveIteratorIterator::CATCH_GET_CHILD);
var_dump(FilesystemIterator::SKIP_DOTS, FilesystemIterator::CURRENT_AS_FILEINFO);
var_dump(CachingIterator::FULL_CACHE, RegexIterator::MATCH, RegexIterator::REPLACE);
var_dump(MultipleIterator::MIT_KEYS_ASSOC, RecursiveTreeIterator::BYPASS_KEY);

// Core / reflection / attributes
var_dump(Attribute::TARGET_CLASS, Attribute::TARGET_METHOD, Attribute::TARGET_ALL);
var_dump(Attribute::IS_REPEATABLE);
var_dump(ReflectionMethod::IS_STATIC, ReflectionClass::IS_READONLY);
var_dump(ReflectionProperty::IS_VIRTUAL, ReflectionClassConstant::IS_FINAL);
var_dump(ReflectionAttribute::IS_INSTANCEOF);

// date, filter, json, random
var_dump(DateTimeInterface::ATOM, DateTimeInterface::RFC3339);
var_dump(DateTimeInterface::RFC2822, DateTimeInterface::W3C);
var_dump(DateTimeZone::AFRICA, DateTimeZone::PER_COUNTRY);
var_dump(FILTER_FLAG_ALLOW_OCTAL, FILTER_VALIDATE_EMAIL, FILTER_FLAG_EMAIL_UNICODE);
var_dump(JSON_THROW_ON_ERROR, JSON_HEX_TAG);

// Global constants from several extensions
var_dump(GLOB_BRACE, GLOB_MARK, GLOB_ERR, GLOB_ONLYDIR, GLOB_NOESCAPE, GLOB_NOSORT);
var_dump(FNM_NOESCAPE, FNM_PATHNAME, FNM_CASEFOLD);
var_dump(FILE_APPEND, SEEK_SET, LOCK_EX, PATHINFO_EXTENSION);
var_dump(DATE_ATOM, DATE_COOKIE, DATE_W3C);
var_dump(MB_CASE_UPPER, PREG_SPLIT_NO_EMPTY, IMAGETYPE_PNG, PASSWORD_BCRYPT);
var_dump(defined('GLOB_BRACE'), defined('ArrayIterator::STD_PROP_LIST'));
var_dump(defined('DATE_ATOM'), defined('ERA_YEAR'));
