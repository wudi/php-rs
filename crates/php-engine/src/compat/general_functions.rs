#[test]
fn assert_options() {
    super::assert_php(
        r#"<?php
// assert()/assert_options() and the deprecated assert.* ini handlers.
function cb($file, $line, $unused, $desc) { echo "cb: $desc\n"; }

assert_options(ASSERT_EXCEPTION, 0);
assert_options(ASSERT_WARNING, 0);

var_dump(assert(true));
var_dump(assert_options(ASSERT_ACTIVE, 1));
var_dump(assert_options(ASSERT_CALLBACK, 'cb'));
var_dump(assert_options(ASSERT_CALLBACK));
var_dump(assert(false));
assert_options(ASSERT_WARNING, 1);
assert(false);
assert_options(ASSERT_CALLBACK, null);
var_dump(assert_options(ASSERT_CALLBACK));
assert_options(ASSERT_WARNING, 0);

assert_options(ASSERT_EXCEPTION, 1);
try {
    assert(false, 'thrown');
} catch (AssertionError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

try {
    assert_options(42);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// a callback that is not callable throws from call_user_function
assert_options(ASSERT_CALLBACK, 'no_such_function');
assert_options(ASSERT_EXCEPTION, 0);
try {
    assert(false);
} catch (Error $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
"#,
        r#"
Deprecated: Constant ASSERT_EXCEPTION is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 5

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 5

Deprecated: Constant ASSERT_WARNING is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 6

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 6
bool(true)

Deprecated: Constant ASSERT_ACTIVE is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 9

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 9
int(1)

Deprecated: Constant ASSERT_CALLBACK is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 10

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 10
NULL

Deprecated: Constant ASSERT_CALLBACK is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 11

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 11
string(2) "cb"
cb: assert(false)
bool(false)

Deprecated: Constant ASSERT_WARNING is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 13

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 13
cb: assert(false)

Warning: assert(): assert(false) failed in /case.php on line 14

Deprecated: Constant ASSERT_CALLBACK is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 15

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 15

Deprecated: Constant ASSERT_CALLBACK is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 16

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 16
NULL

Deprecated: Constant ASSERT_WARNING is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 17

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 17

Deprecated: Constant ASSERT_EXCEPTION is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 19

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 19
AssertionError: thrown

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 27
ValueError: assert_options(): Argument #1 ($option) must be an ASSERT_* constant

Deprecated: Constant ASSERT_CALLBACK is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 33

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 33

Deprecated: Constant ASSERT_EXCEPTION is deprecated since 8.3, as assert_options() is deprecated in /case.php on line 34

Deprecated: Function assert_options() is deprecated since 8.3 in /case.php on line 34
Error: Invalid callback no_such_function, function "no_such_function" not found or invalid function name
"#.as_bytes(),
        0,
    );
}

#[test]
fn callable_forms() {
    super::assert_php(
        r#"<?php
// array callables whose member names its own class, and SEND_USER's
// by-ref warning
class Base
{
    function __construct($msg) { echo __METHOD__ . "($msg)\n"; }
}
class Derived_1 extends Base
{
    public function __construct()
    {
        call_user_func_array(array($this, 'Base::__construct'), func_get_args());
    }
}
class Derived_2 extends Base
{
    public function __construct()
    {
        call_user_func_array(array($this, 'parent::__construct'), func_get_args());
    }
}
class Derived_4 extends Base
{
    public function __construct()
    {
        call_user_func_array('parent::__construct', func_get_args());
    }
}
class E extends Derived_1
{
}
new Derived_1('1');
new Derived_2('2');
new Derived_4('4');

$a = array(3, 1);
var_dump(call_user_func('sort', $a));
var_dump(call_user_func_array('sort', array($a)));
var_dump($a);
"#,
        r#"
Deprecated: Callables of the form ["Derived_1", "Base::__construct"] are deprecated in /case.php on line 12
Base::__construct(1)

Deprecated: Callables of the form ["Derived_2", "parent::__construct"] are deprecated in /case.php on line 19
Base::__construct(2)

Deprecated: Use of "parent" in callables is deprecated in /case.php on line 26
Base::__construct(4)

Warning: sort(): Argument #1 ($array) must be passed by reference, value given in /case.php on line 37
bool(true)

Warning: sort(): Argument #1 ($array) must be passed by reference, value given in /case.php on line 38
bool(true)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(1)
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn class_introspection_edges() {
    super::assert_php(
        r#"<?php
// Object/class introspection edge cases: private-method visibility, the
// Z_PARAM_OBJ_OR_CLASS_NAME messages, forward_static_call's late static
// binding, and the docref'd unserialize warning.
class B {
    public function inherit_pub() {}
    private function inherit_priv() {}
}
class C extends B {
    private function priv() {}
}

var_dump(method_exists('C', 'inherit_pub'));
var_dump(method_exists('C', 'inherit_priv'));
var_dump(method_exists(new C(), 'inherit_priv'));
var_dump(method_exists('C', 'priv'));

class A2 {
    const NAME = 'A2';
    public static function test() { echo static::NAME, "\n"; }
}
class B2 extends A2 {
    const NAME = 'B2';
    public static function test() { forward_static_call(['parent', 'test']); }
    public static function test2() { forward_static_call(['self', 'test']); }
}
B2::test();
B2::test2();

foreach ([1, 1.5, true, null] as $v) {
    try {
        get_class_methods($v);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    get_parent_class('NoSuchClass');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// unserialize's docref names the running function
var_dump(@unserialize('a:1:{'));
"#,
        r#"bool(true)
bool(false)
bool(true)
bool(true)

Deprecated: Use of "parent" in callables is deprecated in /case.php on line 24
B2

Deprecated: Use of "self" in callables is deprecated in /case.php on line 25

Deprecated: Use of "parent" in callables is deprecated in /case.php on line 24
B2
get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, int given
get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, float given
get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, true given
get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, null given
get_parent_class(): Argument #1 ($object_or_class) must be an object or a valid class name, string given
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn debug_zval_dump_refcounts() {
    super::assert_php(
        r#"<?php
class A { public $v = 1; private $p = 2; protected $q = 3; }
$a = new A;
debug_zval_dump($a);
$b = $a;
debug_zval_dump($a);
$arr = [$a];
debug_zval_dump($a);
$s = "hello";
debug_zval_dump($s);
debug_zval_dump("hello");
$r = &$s;
debug_zval_dump($s);
$e = [];
debug_zval_dump($e);
debug_zval_dump([]);
debug_zval_dump([1, 2]);
$x = 5;
debug_zval_dump($x);
debug_zval_dump(null, true, 1.5);
$n = new stdClass;
$n->self = $n;
debug_zval_dump($n);
"#,
        r#"object(A)#1 (3) refcount(2){
  ["v"]=>
  int(1)
  ["p":"A":private]=>
  int(2)
  ["q":protected]=>
  int(3)
}
object(A)#1 (3) refcount(3){
  ["v"]=>
  int(1)
  ["p":"A":private]=>
  int(2)
  ["q":protected]=>
  int(3)
}
object(A)#1 (3) refcount(4){
  ["v"]=>
  int(1)
  ["p":"A":private]=>
  int(2)
  ["q":protected]=>
  int(3)
}
string(5) "hello" interned
string(5) "hello" interned
string(5) "hello" interned
array(0) interned {
}
array(0) interned {
}
array(2) packed refcount(2){
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(5)
NULL
bool(true)
float(1.5)
object(stdClass)#2 (1) refcount(3){
  ["self"]=>
  *RECURSION*
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn debug_zval_dump_shared_values() {
    super::assert_php(
        r#"<?php
// the default table is the only holder of a literal default (the compiler
// consumes it), and two properties holding the same value each count as a
// holder when the dump walks the property slots in place
class B { }
class C {
    public $a = array(1, 2);
    public $b1;
    public $b2;
    public $arr1;
    public $arr2;
    function __construct() {
        $this->b1 = new B;
        $this->b2 = $this->b1;
        $this->arr1 = array("x" => 1);
        $this->arr2 = $this->arr1;
    }
}
$c = new C;
debug_zval_dump($c);
$a = $c->a;
debug_zval_dump($c->a);
unset($a);
$c2 = new C;
debug_zval_dump($c2->a);
function dump_each($values) {
    foreach ($values as $value) {
        debug_zval_dump($value);
    }
}
dump_each(array($c));
"#,
        r#"object(C)#1 (5) refcount(2){
  ["a"]=>
  array(2) packed refcount(2){
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
  ["b1"]=>
  object(B)#2 (0) refcount(2){
  }
  ["b2"]=>
  object(B)#2 (0) refcount(2){
  }
  ["arr1"]=>
  array(1) refcount(3){
    ["x"]=>
    int(1)
  }
  ["arr2"]=>
  array(1) refcount(3){
    ["x"]=>
    int(1)
  }
}
array(2) packed refcount(4){
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) packed refcount(4){
  [0]=>
  int(1)
  [1]=>
  int(2)
}
object(C)#1 (5) refcount(4){
  ["a"]=>
  array(2) packed refcount(3){
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
  ["b1"]=>
  object(B)#2 (0) refcount(2){
  }
  ["b2"]=>
  object(B)#2 (0) refcount(2){
  }
  ["arr1"]=>
  array(1) refcount(5){
    ["x"]=>
    int(1)
  }
  ["arr2"]=>
  array(1) refcount(5){
    ["x"]=>
    int(1)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn get_cfg_var_array() {
    super::assert_php(
        r#"<?php
// -d name[offset]=value builds an array in the configuration hash; ini_get()
// never sees it
var_dump(get_cfg_var('ary'));
var_dump(get_cfg_var('ary2'));
var_dump(ini_get('ary'));
"#,
        b"bool(false)\nbool(false)\nbool(false)\n",
        0,
    );
}

#[test]
fn get_cfg_var_startup() {
    super::assert_php(
        r#"<?php
// only -d values reach the configuration hash; ini_set does not
var_dump(get_cfg_var('precision'));
var_dump(get_cfg_var('session.use_cookies'));
ini_set('precision', 6);
var_dump(get_cfg_var('precision'));
var_dump(get_cfg_var('no.such.directive'));
"#,
        b"bool(false)\nbool(false)\nbool(false)\nbool(false)\n",
        0,
    );
}

#[test]
fn getopt_parsing() {
    super::assert_php(
        r#"<?php
// getopt() reads the process argv (main/getopt.c); a differential case runs
// with no extra arguments, so only the empty result and $rest_index are
// observable here -- the option forms are covered by php-src's getopt*.phpt.
$rest = 0;
var_dump(getopt('a:v', array('long:')));
var_dump($rest);
$argv = array('t.php', '-a', 'x');
var_dump(getopt('a:'));
$argv = null;
var_dump(getopt('a:'));
"#,
        b"array(0) {\n}\nint(0)\narray(0) {\n}\narray(0) {\n}\n",
        0,
    );
}

#[test]
fn header_register_callback() {
    super::assert_php(
        r#"<?php
// header_register_callback() (SAPI.c:111): the callback runs from
// sapi_send_headers before the headers go out, and is dropped once they have.
function cb() {
    echo "callback\n";
}
var_dump(header_register_callback('cb'));
// the callback fires at request shutdown even though nothing was printed
header_register_callback('no_such_function');
"#,
        r#"callback
bool(true)

Fatal error: Uncaught TypeError: header_register_callback(): Argument #1 ($callback) must be a valid callback, function "no_such_function" not found or invalid function name in /case.php:9
Stack trace:
#0 /case.php(9): header_register_callback('no_such_functio...')
#1 {main}
  thrown in /case.php on line 9
"#.as_bytes(),
        255,
    );
}

#[test]
fn ignore_user_abort() {
    super::assert_php(
        r#"<?php
var_dump(connection_aborted(), connection_status());
var_dump(ignore_user_abort());
var_dump(ignore_user_abort(true), ini_get("ignore_user_abort"));
var_dump(ignore_user_abort(false), ini_get("ignore_user_abort"));
"#,
        b"int(0)\nint(0)\nint(0)\nint(0)\nstring(1) \"1\"\nint(1)\nstring(1) \"0\"\n",
        0,
    );
}

#[test]
fn ini_get_all() {
    super::assert_php(
        r#"<?php
// ini_get_all() (basic_functions.c:1914): details vs plain values, the
// per-module filter and the warning for an unknown extension.
$all = ini_get_all('pcre');
var_dump(array_keys($all));
var_dump($all['pcre.backtrack_limit']);
var_dump(ini_get_all('pcre', false));
var_dump(ini_get_all('nosuchextension'));
var_dump(ini_get_all(''));
"#,
        r#"array(3) {
  [0]=>
  string(20) "pcre.backtrack_limit"
  [1]=>
  string(8) "pcre.jit"
  [2]=>
  string(20) "pcre.recursion_limit"
}
array(3) {
  ["global_value"]=>
  string(7) "1000000"
  ["local_value"]=>
  string(7) "1000000"
  ["access"]=>
  int(7)
}
array(3) {
  ["pcre.backtrack_limit"]=>
  string(7) "1000000"
  ["pcre.jit"]=>
  string(1) "1"
  ["pcre.recursion_limit"]=>
  string(6) "100000"
}

Warning: ini_get_all(): Extension "nosuchextension" cannot be found in /case.php on line 8
bool(false)

Warning: ini_get_all(): Extension "" cannot be found in /case.php on line 9
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn output_add_rewrite_var() {
    super::assert_php(
        r#"<?php
// output_add_rewrite_var() (url_scanner_ex.re): href and form rewriting with
// a host whitelist, the hidden inputs, and output_reset_rewrite_vars().
ini_set('url_rewriter.tags', 'a=href,area=href,frame=src,form=');
ini_set('url_rewriter.hosts', 'php.net,www.php.net');
output_add_rewrite_var('<name>', '<value>');
?>
<a href=""> </a>
<a href="./foo.php"> </a>
<a href="//php.net/foo.php"> </a>
<a href="http://php.net/foo.php"> </a>
<a href="bad://php.net/foo.php"> </a>
<a href="//www.php.net/foo.php"> </a>

<form method="get"> </form>
<form action="./foo.php" method="get"> </form>
<form action="http://php.net/bar.php" method="get"> </form>
<form action="bad://php.net/bar.php" method="get"> </form>
<?php
output_add_rewrite_var('<n2>', '<v2>');
?>
<a href="./y.php"> </a>
<?php
output_reset_rewrite_vars();
?>
<a href="./z.php"> </a>
"#,
        r#"<a href=""> </a>
<a href="./foo.php"> </a>
<a href="//php.net/foo.php"> </a>
<a href="http://php.net/foo.php"> </a>
<a href="bad://php.net/foo.php"> </a>
<a href="//www.php.net/foo.php"> </a>

<form method="get"> </form>
<form action="./foo.php" method="get"> </form>
<form action="http://php.net/bar.php" method="get"> </form>
<form action="bad://php.net/bar.php" method="get"> </form>
<a href="./y.php"> </a>
<a href="./z.php"> </a>
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parse_ini_values() {
    super::assert_php(
        r#"<?php
// parse_ini_string: whitespace, constants, bool words, quotes and fallbacks
define('QQ', 'zz');
var_dump(parse_ini_string("a = QQ QQ\n"));
var_dump(parse_ini_string("a = E_ALL E_NOTICE\n"));
var_dump(parse_ini_string("a = true \n"));
var_dump(parse_ini_string("a = \t true  \n"));
var_dump(parse_ini_string("a = one  \n"));
var_dump(parse_ini_string("a = 'x' 1\n"));
var_dump(parse_ini_string("a = \"q q\" \"r\"\n"));
var_dump(parse_ini_string("a = \$dollar_sign\$ \n"));
var_dump(parse_ini_string("a = \${undefined_var:-true}\n"));
var_dump(parse_ini_string("a = \${undefined_var:-false}\n"));
var_dump(parse_ini_string("[\"\${undefined_var:-foo}\"]\nb = 1\n", true));
var_dump(parse_ini_string("[MYCONST]\nMYCONST = MYCONST\n", true));
var_dump(parse_ini_string("a = special case\\\n"));
var_dump(parse_ini_string("[sec]\na = 1\n", true, INI_SCANNER_RAW));
"#,
        r#"array(1) {
  ["a"]=>
  string(5) "zz zz"
}
array(1) {
  ["a"]=>
  string(7) "30719 8"
}
array(1) {
  ["a"]=>
  string(1) "1"
}
array(1) {
  ["a"]=>
  string(1) "1"
}
array(1) {
  ["a"]=>
  string(3) "one"
}
array(1) {
  ["a"]=>
  string(3) "x 1"
}
array(1) {
  ["a"]=>
  string(4) "q qr"
}
array(1) {
  ["a"]=>
  string(14) "$dollar_sign$ "
}
array(1) {
  ["a"]=>
  string(1) "1"
}
array(1) {
  ["a"]=>
  string(0) ""
}
array(1) {
  ["foo"]=>
  array(1) {
    ["b"]=>
    string(1) "1"
  }
}
array(1) {
  ["MYCONST"]=>
  array(1) {
    ["MYCONST"]=>
    string(7) "MYCONST"
  }
}
array(1) {
  ["a"]=>
  string(13) "special case\"
}
array(1) {
  ["sec"]=>
  array(1) {
    ["a"]=>
    string(1) "1"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "password-argon2")]
#[test]
fn password() {
    super::assert_php(
        r#"<?php
// password_hash() family: verification against fixed hashes, algorithm
// identification, cost handling and the argument checks. Hashing itself
// draws a fresh salt, so only the shape of a fresh hash is checked.
$bcrypt = '$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y';

var_dump(password_get_info($bcrypt));
var_dump(password_get_info('$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_get_info('$argon2i$v=19$m=65536,t=3,p=1$SWhIcG5MT21Pc01PbWdVZw$WagZELICsz7jlqOR2YzoEVTWb2oOX1tYdnhZYXxptbU'));

var_dump(password_verify('password', '$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_verify('wrong', '$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_verify('test', '$argon2i$v=19$m=65536,t=3,p=1$OEVjWWs2Z3YvWlNZQ0ZmNw$JKin7ahjmh8JYvMyFcXri0Ss/Uvd3uYpD7MG6C/5Cy0'));

var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT));
var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT, ['cost' => 10]));
var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT, ['cost' => 11]));
var_dump(password_needs_rehash($bcrypt, 'nope'));
var_dump(password_needs_rehash('', PASSWORD_BCRYPT));

var_dump(password_algos());

$h = password_hash('secret', PASSWORD_BCRYPT, ['cost' => 4]);
var_dump(strlen($h), substr($h, 0, 7), password_verify('secret', $h));

foreach (['cost' => 3, 'cost' => 32] as $opts) {
    try {
        password_hash('secret', PASSWORD_BCRYPT, $opts);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    password_hash('secret', 'nope');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    password_hash("a\0b", PASSWORD_BCRYPT);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"array(3) {
  ["algo"]=>
  string(2) "2y"
  ["algoName"]=>
  string(6) "bcrypt"
  ["options"]=>
  array(1) {
    ["cost"]=>
    int(10)
  }
}
array(3) {
  ["algo"]=>
  NULL
  ["algoName"]=>
  string(7) "unknown"
  ["options"]=>
  array(0) {
  }
}
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(65536)
    ["time_cost"]=>
    int(3)
    ["threads"]=>
    int(1)
  }
}
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
array(3) {
  [0]=>
  string(2) "2y"
  [1]=>
  string(7) "argon2i"
  [2]=>
  string(8) "argon2id"
}
int(60)
string(7) "$2y$04$"
bool(true)

Fatal error: Uncaught TypeError: password_hash(): Argument #3 ($options) must be of type array, int given in /case.php:28
Stack trace:
#0 /case.php(28): password_hash(Object(SensitiveParameterValue), '2y', 32)
#1 {main}
  thrown in /case.php on line 28
"#.as_bytes(),
        255,
    );
}

#[test]
fn php_uname_invalid_mode() {
    super::assert_php(
        r#"<?php
try { var_dump(php_uname('')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('test')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('z')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('s') !== ''); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
"#,
        r#"ValueError: php_uname(): Argument #1 ($mode) must be a single character
ValueError: php_uname(): Argument #1 ($mode) must be a single character
ValueError: php_uname(): Argument #1 ($mode) must be one of "a", "m", "n", "r", "s", or "v"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn redeclare_and_last_error() {
    super::assert_php(
        r#"<?php
// class_redeclaration_error's message, and the trace error_get_last()
// reports for a fatal error (EG(last_fatal_error_backtrace))
register_shutdown_function(function () {
    $e = error_get_last();
    var_dump(array_keys($e));
    var_dump($e['trace'][1]['function']);
});
function boom()
{
    eval("class Foo {}; class Foo {}");
}
boom();
"#,
        r#"
Fatal error: Cannot redeclare class Foo (previously declared in /case.php(11) : eval()'d code:1) in /case.php(11) : eval()'d code on line 1
Stack trace:
#0 /case.php(11): eval()
#1 /case.php(13): boom()
#2 {main}
array(5) {
  [0]=>
  string(4) "type"
  [1]=>
  string(7) "message"
  [2]=>
  string(4) "file"
  [3]=>
  string(4) "line"
  [4]=>
  string(5) "trace"
}
string(4) "boom"
"#.as_bytes(),
        255,
    );
}

#[test]
fn shutdown_no_call_frame() {
    super::assert_php(
        r#"<?php
// a shutdown function registered from the top level has no previous call
// frame: locations report [no active file]:0 and func_* see a dynamic call
register_shutdown_function(function () {
    try {
        func_get_args();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        forward_static_call('strlen', 'x');
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
});
echo "done\n";
"#,
        b"done\nCannot call forward_static_call() when no class scope is active\n",
        0,
    );
}

#[test]
fn sleep_usleep_negative() {
    super::assert_php(
        r#"<?php
foreach (['sleep', 'usleep'] as $f) {
    try { $f(-10); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    var_dump($f(0));
}
"#,
        r#"sleep(): Argument #1 ($seconds) must be greater than or equal to 0
int(0)
usleep(): Argument #1 ($microseconds) must be greater than or equal to 0
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ticks() {
    super::assert_php(
        r#"<?php
// TICKS ops follow every ticked statement; the tick scope is fixed at compile
// time (a function body inherits it), and a function is unticked.
declare(ticks=2);

function tick() { echo "tick\n"; }
function f() { echo "a\n"; echo "b\n"; }

register_tick_function('tick');
echo "one\n";
f();
echo "two\n";
if (true) { echo "three\n"; }

class C { const X = 1; }
declare(ticks=1) {
    echo "block\n";
    echo "block2\n";
}
echo "after\n";

unregister_tick_function('tick');
echo "quiet\n";
var_dump(register_tick_function('tick'));
echo "back\n";
"#,
        r#"tick
one
tick
a
tick
b
tick
tick
two
tick
three
tick
block
tick
block2
tick
after
tick
quiet
bool(true)
tick
back
tick
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn password_argon2() {
    super::assert_php(
        r#"<?php
// Argon2 v16 hashes of "sample", with and without the optional version field.
$legacy = [
    'argon2i' => '$argon2i$m=8,t=1,p=1$c2FtcGxlLXNhbHQtMTIzNA$UUm5lt1/7akrt5hzTyOHXEg3GCvbQsC69kqtg6CmqfA',
    'argon2id' => '$argon2id$m=8,t=1,p=1$c2FtcGxlLXNhbHQtMTIzNA$qCtDJkqCebc41j/zXck/ViAZxmf3s0isX9te7Nh6cK0',
];
foreach ($legacy as $algo => $hash) {
    $explicit = str_replace('$m=', '$v=16$m=', $hash);
    foreach ([$hash, $explicit] as $encoded) {
        var_dump(password_verify('sample', $encoded), password_verify('wrong', $encoded));
        var_dump(password_get_info($encoded), password_needs_rehash($encoded, $algo));
        var_dump(password_needs_rehash($encoded, $algo, ['memory_cost' => 8, 'time_cost' => 1]));
    }

    foreach (['m=08,t=1,p=1', 't=1,m=8,p=1', 'm=8,t=1,p=1,x=1'] as $cost) {
        var_dump(password_verify('sample', str_replace('m=8,t=1,p=1', $cost, $explicit)));
    }
    var_dump(password_verify('sample', $explicit . '='));
    var_dump(password_verify('sample', $explicit . "\0suffix"));
    var_dump(password_verify('sample', str_replace('v=16', 'v=19', $explicit)));

    // PHP keeps fields scanned before a malformed or missing parameter.
    foreach (['v=19$m=33,t=2', 'v=19$m=9,t=3,p=4tail', 'v=19$m=12,bad'] as $fields) {
        $partial = '$' . $algo . '$' . $fields;
        var_dump(password_get_info($partial), password_needs_rehash($partial, $algo));
    }

    $opts = ['memory_cost' => 33, 'time_cost' => 2, 'threads' => 2];
    $password = "a\0b\xff";
    $fresh = password_hash($password, $algo, $opts);
    var_dump(explode('$', $fresh)[2], strlen($fresh), password_get_info($fresh));
    var_dump(password_verify($password, $fresh), password_verify('a', $fresh));
    var_dump(password_needs_rehash($fresh, $algo, $opts));

    foreach ([-1, 0, 2, 16777216] as $threads) {
        try {
            password_hash('test', $algo, ['memory_cost' => 8, 'time_cost' => 1, 'threads' => $threads]);
        } catch (ValueError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
"#,
        r#"bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(65536)
    ["time_cost"]=>
    int(4)
    ["threads"]=>
    int(1)
  }
}
bool(true)
bool(true)
bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(8)
    ["time_cost"]=>
    int(1)
    ["threads"]=>
    int(1)
  }
}
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(33)
    ["time_cost"]=>
    int(2)
    ["threads"]=>
    int(1)
  }
}
bool(true)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(9)
    ["time_cost"]=>
    int(3)
    ["threads"]=>
    int(4)
  }
}
bool(true)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(12)
    ["time_cost"]=>
    int(4)
    ["threads"]=>
    int(1)
  }
}
bool(true)
string(4) "v=19"
int(93)
array(3) {
  ["algo"]=>
  string(7) "argon2i"
  ["algoName"]=>
  string(7) "argon2i"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(33)
    ["time_cost"]=>
    int(2)
    ["threads"]=>
    int(2)
  }
}
bool(true)
bool(false)
bool(false)
Invalid number of threads
Invalid number of threads
Memory cost is too small
Invalid number of threads
bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(65536)
    ["time_cost"]=>
    int(4)
    ["threads"]=>
    int(1)
  }
}
bool(true)
bool(true)
bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(8)
    ["time_cost"]=>
    int(1)
    ["threads"]=>
    int(1)
  }
}
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(33)
    ["time_cost"]=>
    int(2)
    ["threads"]=>
    int(1)
  }
}
bool(true)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(9)
    ["time_cost"]=>
    int(3)
    ["threads"]=>
    int(4)
  }
}
bool(true)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(12)
    ["time_cost"]=>
    int(4)
    ["threads"]=>
    int(1)
  }
}
bool(true)
string(4) "v=19"
int(94)
array(3) {
  ["algo"]=>
  string(8) "argon2id"
  ["algoName"]=>
  string(8) "argon2id"
  ["options"]=>
  array(3) {
    ["memory_cost"]=>
    int(33)
    ["time_cost"]=>
    int(2)
    ["threads"]=>
    int(2)
  }
}
bool(true)
bool(false)
bool(false)
Invalid number of threads
Invalid number of threads
Memory cost is too small
Invalid number of threads
"#
        .as_bytes(),
        0,
    );
}
