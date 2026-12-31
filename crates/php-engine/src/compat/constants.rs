#[test]
fn dynamic_string_literal() {
    super::assert_php(
        r#"<?php
$value = str_repeat('abc', 3);
define('SHARED_LEFT', $value);
define('SHARED_RIGHT', $value);
define('SEPARATE', str_repeat('abc', 3));
eval(<<<'PHP'
function left_value() { return SHARED_LEFT; }
function right_value() { return SHARED_RIGHT; }
debug_zval_dump(left_value(), right_value(), SEPARATE);
debug_zval_dump(constant('SHARED_LEFT'), constant('SEPARATE'));
PHP);
debug_zval_dump($value);
"#,
        r#"string(9) "abcabcabc" interned
string(9) "abcabcabc" interned
string(9) "abcabcabc" interned
string(9) "abcabcabc" refcount(4)
string(9) "abcabcabc" refcount(2)
string(9) "abcabcabc" refcount(4)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reference_constants() {
    let (noescape, pathname, era_year) = if cfg!(target_os = "linux") {
        (2, 1, true)
    } else {
        (1, 2, false)
    };
    super::assert_php(
        r#"<?php
// Global and class constant values supplied by the generated reference tables.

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
"#,
        format!(
            r#"int(1)
int(2)
int(1)
int(2)
int(4)
int(2)
int(0)
int(1)
int(0)
int(1)
int(2)
int(3)
int(1)
int(2)
int(4)
int(8)
int(0)
int(1)
int(2)
int(16)
int(4096)
int(0)
int(256)
int(0)
int(4)
int(2)
int(8)
int(1)
int(4)
int(127)
int(128)
int(16)
int(65536)
int(512)
int(32)
int(2)
string(13) "Y-m-d\TH:i:sP"
string(13) "Y-m-d\TH:i:sP"
string(16) "D, d M Y H:i:s O"
string(13) "Y-m-d\TH:i:sP"
int(1)
int(4096)
int(1)
int(274)
int(1048576)
int(4194304)
int(1)
int(128)
int(8)
int(4)
int(1073741824)
int(4096)
int(32)
int({noescape})
int({pathname})
int(16)
int(8)
int(0)
int(2)
int(4)
string(13) "Y-m-d\TH:i:sP"
string(16) "l, d-M-Y H:i:s T"
string(13) "Y-m-d\TH:i:sP"
int(0)
int(1)
int(3)
string(2) "2y"
bool(true)
bool(true)
bool(true)
bool({era_year})
"#
        )
        .as_bytes(),
        0,
    );
}
