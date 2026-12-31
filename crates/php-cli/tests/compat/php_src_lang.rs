#[test]
fn bcmath_gh17398() {
    super::Case::new("php_src_lang/bcmath_gh17398.php", r#"<?php
// requires: bcmath
ini_set('memory_limit', '128M');
bcmul('0', '0', 2147483647);
"#)
        .check(b"Hard memory limit of 268435456 bytes exhausted (tried to allocate 2147500032 bytes) in Standard input code on line 4\n", 137);
}

#[test]
fn concat_temporary_memory() {
    super::Case::new(
        "php_src_lang/concat_temporary_memory.php",
        r#"<?php
ini_set('memory_limit', '10M');
$elems = '{}'.str_repeat(',{}', 1024*1024);
$json = '[' . $elems . ']';
var_dump(strlen($elems), strlen($json), substr($json, 0, 8), substr($json, -8));
unset($elems, $json);
$s = str_repeat('x', 100);
$alias = $s;
$ref =& $s;
$r = ($s . 'a') . 'b';
var_dump(strlen($s), $s === $alias, $s === $ref, substr($r, -3));
class StringPart {
    public function __toString(): string { echo "convert\n"; return 'part'; }
}
var_dump(('prefix' . new StringPart) . 'suffix');
"#,
    )
    .check(
        r#"int(3145730)
int(3145732)
string(8) "[{},{},{"
string(8) "},{},{}]"
int(100)
bool(true)
bool(true)
string(3) "xab"
convert
string(16) "prefixpartsuffix"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn date_parse_diagnostic_limit() {
    super::Case::new(
        "php_src_lang/date_parse_diagnostic_limit.php",
        r#"<?php
// requires: date
ini_set('memory_limit', '64M');
$result = date_parse(str_repeat("\x01", 4 * 1024 * 1024));
var_dump(count($result['errors']));
"#,
    )
    .check(b"int(1000)\n", 0);
}

#[test]
fn dense_case_dispatch() {
    super::Case::new(
        "php_src_lang/dense_case_dispatch.php",
        super::shared::PHP_SRC_LANG_DENSE_CASE_DISPATCH,
    )
    .check(
        r#"checked a min
checked b low
checked first first fallthrough
checked string first fallthrough
checked Unhandled match case '-2e0' first fallthrough
checked Unhandled match case -1 miss
checked zero zero
checked one miss
checked two two
checked Unhandled match case 3 miss
checked four four
checked Unhandled match case true min
checked Unhandled match case NULL zero
checked Unhandled match case 2.0 two
checked Unhandled match case -9223372036854775808 miss
checked Unhandled match case 9223372036854775807 miss
40 40
0 0
3 3
99 99
99 99
[11,-2]
[-1,21]
[-1,27]
[17,-2]
[-1,-2]
[-1,-2]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dispatch_poll_edges() {
    super::Case::new(
        "php_src_lang/dispatch_poll_edges.php",
        r#"<?php
$labels = $cases = '';
for ($i = 0; $i < 1024; $i++) {
    $labels .= "$i => $i,";
    $cases .= "case $i: return $i;";
}
eval('function strictPoll($x) { return match($x) {' . $labels . 'default => -1}; }');
eval('function loosePoll($x) { switch($x) {' . $cases . 'default: return -1;} }');
function checkPoll() {
    $keys = [0, 1023, -1, '1023', 513, 1024, 1, 999, '0', null, 11.0];
    $a = $b = 0;
    for ($i = 0; $i < 4096; $i++) {
        $x = $keys[$i % count($keys)];
        $a += strictPoll($x);
        $b += loosePoll($x);
    }
    echo $a, ' ', $b, "\n";
}
checkPoll();
set_time_limit(60);
try { checkPoll(); }
finally { set_time_limit(0); }
checkPoll();
"#,
    )
    .check(b"942181 1329341\n942181 1329341\n942181 1329341\n", 0);
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_namespace_clone_xinclude() {
    super::Case::new(
        "php_src_lang/dom_namespace_clone_xinclude.php",
        r#"<?php
// requires: dom
$path = tempnam(sys_get_temp_dir(), 'dom-xinclude-');
file_put_contents($path, '<included/>');

$doc = new DOMDocument();
$doc->loadXML(
    '<root xmlns:xi="http://www.w3.org/2001/XInclude">'
    . '<xi:include href="file://' . htmlspecialchars($path, ENT_XML1) . '" xmlns:local="urn:test"/>'
    . '</root>'
);
$xpath = new DOMXPath($doc);
$include = $doc->documentElement->firstChild;
$attributeNamespace = clone $include->getAttributeNode('xmlns:local');
$xpathNamespace = $xpath->query('namespace::local', $include)->item(0);
$live = clone $xpathNamespace;
var_dump($attributeNamespace->nodeValue, $attributeNamespace->parentElement === $include);
var_dump($live->nodeName, $live->parentNode === $include, $live->isConnected);
var_dump($doc->contains($attributeNamespace), $doc->contains($live));

var_dump($doc->xinclude());
$detached = clone $xpathNamespace;
var_dump($detached->nodeName, $detached->nodeValue);
var_dump($detached->parentNode, $detached->parentElement, $detached->isConnected);
var_dump($doc->contains($detached));
unlink($path);
"#,
    )
    .check(
        r#"string(8) "urn:test"
bool(true)
string(11) "xmlns:local"
bool(true)
bool(true)
bool(true)
bool(true)
int(1)
string(11) "xmlns:local"
string(8) "urn:test"
NULL
NULL
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn indexed_case_limits() {
    super::Case::new(
        "php_src_lang/indexed_case_limits.php",
        super::shared::PHP_SRC_LANG_INDEXED_CASE_LIMITS,
    )
    .check(
        r#"s01
i1
sci
ws
other
true
null
other
first
ref
UnhandledMatchError
I-low
I-low
I-high
I-miss
I-miss
I-miss
I-miss
I-miss
I-miss
I-miss
I-miss
I-miss
I-miss
S-low
S-low
S-low
S-low
S-low
S-low
S-low
S-low
S-high
S-high
S-high
S-high
S-high
S-high
S-high
S-high
finally:13
break:13
included
evaluated
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn initial_chunk_limit() {
    super::Case::new(
        "php_src_lang/initial_chunk_limit.php",
        r#"<?php
// The first small allocation uses the existing chunk even when the CLI
// installs the limit before any request storage is charged (bug #70258).
if (($argv[1] ?? '') !== 'child') {
    exec(escapeshellarg(PHP_BINARY) . ' -n -d memory_limit=2M '
        . escapeshellarg(__FILE__) . ' child 2>&1', $lines, $status);
    var_dump(in_array('constructed', $lines, true));
    var_dump(substr_count(implode("\n", $lines), 'Fatal error: Allowed memory size'), $status);
    exit;
}
class InitialChunk {
    public function fill() {
        echo "constructed\n";
        $array = ['key' => true];
        for ($i = 0; $i < 200000; ++$i) $array[] = 1;
    }
}
(new InitialChunk())->fill();
"#,
    )
    .with_script()
    .check(b"bool(true)\nint(1)\nint(255)\n", 0);
}

#[cfg(feature = "ext-mbstring")]
// The native stack guard is calibrated for optimized frames.
#[cfg(not(debug_assertions))]
#[test]
fn mb_encoding_recursive_stack_limit() {
    // PHP reserves an additional 16 KiB for alloca outside macOS.
    let limit = if cfg!(target_os = "macos") {
        229376
    } else {
        212992
    };
    super::Case::new("php_src_lang/mb_encoding_recursive_stack_limit.php", r#"<?php
// requires: mbstring
if (($argv[1] ?? '') !== 'child') {
    passthru(escapeshellarg(PHP_BINARY) . ' -n -d zend.max_allowed_stack_size=256K ' . escapeshellarg(__FILE__) . ' child', $status);
    exit($status);
}

$deep = 'x';
for ($i = 0; $i < 30000; $i++) {
    $deep = [$deep];
}

foreach (['mb_check_encoding', 'mb_convert_encoding'] as $operation) {
    try {
        $operation([$deep, $deep], 'UTF-8');
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
        var_dump($e->getPrevious());
    }
    var_dump($operation(['shallow'], 'UTF-8'));
}

while (is_array($deep)) {
    $deep = $deep[0];
}
"#)
        .with_script()
        .check(format!(r#"Maximum call stack size of {limit} bytes (zend.max_allowed_stack_size - zend.reserved_stack_size) reached. Infinite recursion?
NULL
bool(true)
Maximum call stack size of {limit} bytes (zend.max_allowed_stack_size - zend.reserved_stack_size) reached. Infinite recursion?
NULL
array(1) {{
  [0]=>
  string(7) "shallow"
}}
"#).as_bytes(), 0);
}

#[test]
fn oom_array_chunk() {
    super::Case::new("php_src_lang/oom_array_chunk.php", r#"<?php
ini_set('memory_limit', '8M');
$input = array_fill(0, 250000, 0);
array_chunk($input, 1);
echo "not reached\n";
?>
"#)
        .check(r#"
Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 4210688 bytes) in Standard input code on line 4
Stack trace:
#0 Standard input code(4): array_chunk(Array, 1)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn oom_array_map_zip() {
    super::Case::new("php_src_lang/oom_array_map_zip.php", r#"<?php
ini_set('memory_limit', '8M');
$input = array_fill(0, 250000, 0);
array_map(null, $input, $input);
echo "not reached\n";
?>
"#)
        .check(r#"
Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 4210688 bytes) in Standard input code on line 4
Stack trace:
#0 Standard input code(4): array_map(NULL, Array, Array)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn oom_unserialize_uppercase_class() {
    super::Case::new("php_src_lang/oom_unserialize_uppercase_class.php", r#"<?php
$length = 4 * 1024 * 1024;
$payload = 'O:' . $length . ':"' . str_repeat('A', $length) . '":0:{}';
ini_set('memory_limit', '14M');
$value = unserialize($payload);
var_dump(gettype($value));
"#)
        .check(r#"
Fatal error: Allowed memory size of 14680064 bytes exhausted (tried to allocate 4210688 bytes) in Standard input code on line 5
Stack trace:
#0 Standard input code(5): unserialize('O:4194304:"AAAA...')
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn pcre_bug81243() {
    super::Case::new(
        "php_src_lang/pcre_bug81243.php",
        r#"<?php
$test_string = str_repeat('Eins zwei drei', 2000);

$replaced = preg_replace('/\s/', '-', $test_string);
$mem0 = memory_get_usage();
$replaced = str_repeat($replaced, 1);
$mem1 = memory_get_usage();
var_dump($mem0 == $mem1);

$replaced = preg_replace_callback('/\s/', function ($_) {return '-';}, $test_string);
$mem0 = memory_get_usage();
$replaced = str_repeat($replaced, 1);
$mem1 = memory_get_usage();
var_dump($mem0 == $mem1);
?>
"#,
    )
    .check(b"bool(true)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_bug_34630() {
    super::Case::new("php_src_lang/pdo_regression_bug_34630.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_34630.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$driver = $db->getAttribute(PDO::ATTR_DRIVER_NAME);
$is_oci = $driver == 'oci';

if ($is_oci) {
    $db->exec('CREATE TABLE test34630 (id int NOT NULL PRIMARY KEY, val BLOB)');
} else {
    $db->exec('CREATE TABLE test34630 (id int NOT NULL PRIMARY KEY, val VARCHAR(256))');
}
$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);

$fp = tmpfile();
fwrite($fp, "I am the LOB data");
rewind($fp);

if ($is_oci) {
    /* oracle is a bit different; you need to initiate a transaction otherwise
     * the empty blob will be committed implicitly when the statement is
     * executed */
    $db->beginTransaction();
    $insert = $db->prepare("insert into test34630 (id, val) values (1, EMPTY_BLOB()) RETURNING val INTO :blob");
} else {
    $insert = $db->prepare("insert into test34630 (id, val) values (1, :blob)");
}
$insert->bindValue(':blob', $fp, PDO::PARAM_LOB);
$insert->execute();
$insert = null;

$db->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);
var_dump($db->query("SELECT * from test34630")->fetchAll(PDO::FETCH_ASSOC));

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"array(1) {
  [0]=>
  array(2) {
    ["id"]=>
    string(1) "1"
    ["val"]=>
    string(17) "I am the LOB data"
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_bug_38253() {
    super::Case::new("php_src_lang/pdo_regression_bug_38253.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_38253.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$pdo = PDOTest::factory();

$pdo->exec ("create table test38253 (id integer primary key, n varchar(255))");
$pdo->exec ("INSERT INTO test38253 (id, n) VALUES (1, 'hi')");

$pdo->setAttribute (PDO::ATTR_DEFAULT_FETCH_MODE, PDO::FETCH_CLASS);
$stmt = $pdo->prepare ("SELECT * FROM test38253");
$stmt->execute();
var_dump($stmt->fetchAll());

$pdo->setAttribute (PDO::ATTR_DEFAULT_FETCH_MODE, PDO::FETCH_FUNC);
$stmt = $pdo->prepare ("SELECT * FROM test38253");
$stmt->execute();
var_dump($stmt->fetchAll());

$pdo->setAttribute (PDO::ATTR_DEFAULT_FETCH_MODE, PDO::FETCH_INTO);
$stmt = $pdo->prepare ("SELECT * FROM test38253");
$stmt->execute();
var_dump($stmt->fetch());

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"
Warning: PDOStatement::fetchAll(): SQLSTATE[HY000]: General error: No fetch class specified in @SCRIPT@ on line 13

Warning: PDOStatement::fetchAll(): SQLSTATE[HY000]: General error in @SCRIPT@ on line 13
array(0) {
}

Warning: PDOStatement::fetchAll(): SQLSTATE[HY000]: General error: No fetch function specified in @SCRIPT@ on line 18

Warning: PDOStatement::fetchAll(): SQLSTATE[HY000]: General error in @SCRIPT@ on line 18
array(0) {
}

Warning: PDOStatement::fetch(): SQLSTATE[HY000]: General error: No fetch-into object specified. in @SCRIPT@ on line 23

Warning: PDOStatement::fetch(): SQLSTATE[HY000]: General error in @SCRIPT@ on line 23
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_bug_44173() {
    super::Case::new(
        "php_src_lang/pdo_regression_bug_44173.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_44173.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec("CREATE TABLE test44173 (x int)");
$db->exec("INSERT INTO test44173 VALUES (1)");


// Bug entry [2] -- 1 is PDO::FETCH_LAZY
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_LAZY, 0, []);
    var_dump($stmt);
} catch (\TypeError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [3]
try {
    $stmt = $db->query("SELECT * FROM test44173", 'abc');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Bug entry [4]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_CLASS, 0, 0, 0);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [5]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_INTO);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [6]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_COLUMN);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [7]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_CLASS);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"PDO::query() expects exactly 2 arguments for the fetch mode provided, 4 given
PDO::query(): Argument #2 ($fetchMode) must be of type ?int, string given
PDO::query() expects at most 4 arguments for the fetch mode provided, 5 given
PDO::query() expects exactly 3 arguments for the fetch mode provided, 2 given
PDO::query() expects exactly 3 arguments for the fetch mode provided, 2 given
PDO::query() expects at least 3 arguments for the fetch mode provided, 2 given
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_bug_46292() {
    super::Case::new("php_src_lang/pdo_regression_bug_46292.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_46292.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$pdoDb = PDOTest::factory();

class myclass {
    public $val;
    public string $group_name;

    public function __construct() {
        printf("%s()\n", __METHOD__);
    }
}

class myclass2 extends myclass { }

$pdoDb->setAttribute(PDO::ATTR_EMULATE_PREPARES, false);
$pdoDb->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);

$pdoDb->query('CREATE TABLE test_46292 (name VARCHAR(20) NOT NULL, group_name VARCHAR(20), val VARCHAR(1))');

$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '1')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass2', 'beta', '2')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '0')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass3', 'beta', '0')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '1')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass2', 'beta', '2')");

$stmt = $pdoDb->prepare("SELECT * FROM test_46292");

var_dump($stmt->setFetchMode(PDO::FETCH_CLASS | PDO::FETCH_CLASSTYPE | PDO::FETCH_GROUP));
$stmt->execute();

var_dump($stmt->fetch());
var_dump($stmt->fetch());
var_dump($stmt->fetchAll());
?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"bool(true)
myclass::__construct()
object(myclass)#@ID3@ (2) {
  ["val"]=>
  string(1) "1"
  ["group_name"]=>
  string(5) "alpha"
}
myclass::__construct()
object(myclass2)#@ID3@ (2) {
  ["val"]=>
  string(1) "2"
  ["group_name"]=>
  string(4) "beta"
}
myclass::__construct()
myclass::__construct()
myclass::__construct()
array(2) {
  ["alpha"]=>
  array(2) {
    [0]=>
    object(myclass)#@ID3@ (1) {
      ["val"]=>
      string(1) "0"
      ["group_name"]=>
      uninitialized(string)
    }
    [1]=>
    object(myclass)#@ID5@ (1) {
      ["val"]=>
      string(1) "1"
      ["group_name"]=>
      uninitialized(string)
    }
  }
  ["beta"]=>
  array(2) {
    [0]=>
    object(stdClass)#@ID4@ (1) {
      ["val"]=>
      string(1) "0"
    }
    [1]=>
    object(myclass2)#@ID6@ (1) {
      ["val"]=>
      string(1) "2"
      ["group_name"]=>
      uninitialized(string)
    }
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_bug_79106_collision() {
    super::Case::new(
        "php_src_lang/pdo_regression_bug_79106_collision.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_79106_collision.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$stmt = $db->query('SELECT 11111 as "1", 22222 as "2"');
var_dump($stmt->fetchAll());
?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"array(1) {
  [0]=>
  array(3) {
    [1]=>
    string(5) "11111"
    [0]=>
    string(5) "11111"
    [2]=>
    string(5) "22222"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_get_gc_bound_params() {
    super::Case::new("php_src_lang/pdo_regression_get_gc_bound_params.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/get_gc_bound_params.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';

class Tracked {
    public static array $collected = [];

    public function __construct(public string $name, public PDOStatement $stmt) {}

    public function __destruct() {
        self::$collected[] = $this->name;
    }
}

$db = PDOTest::factory();
$db->exec('CREATE TABLE get_gc_bound_params (a INT, b INT)');

$insert = $db->prepare('INSERT INTO get_gc_bound_params VALUES (?, ?)');
$param = new Tracked('param', $insert);
$insert->bindParam(1, $param, PDO::PARAM_INT);
$paramOption = null;
$insert->bindParam(2, $paramOption, PDO::PARAM_INT, 0, new Tracked('param driver option', $insert));

$select = $db->query('SELECT a, b FROM get_gc_bound_params');
$column = new Tracked('column', $select);
$select->bindColumn(1, $column, PDO::PARAM_INT);
$columnOption = null;
$select->bindColumn(2, $columnOption, PDO::PARAM_INT, 0, new Tracked('column driver option', $select));

unset($param, $paramOption, $column, $columnOption, $insert, $select, $db);
var_dump(Tracked::$collected);
gc_collect_cycles();
sort(Tracked::$collected);
var_dump(Tracked::$collected);
?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"array(0) {
}
array(4) {
  [0]=>
  string(6) "column"
  [1]=>
  string(20) "column driver option"
  [2]=>
  string(5) "param"
  [3]=>
  string(19) "param driver option"
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_007() {
    super::Case::new(
        "php_src_lang/pdo_regression_pdo_007.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_007.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE test007(id CHAR(1) NOT NULL PRIMARY KEY, val VARCHAR(10))');
$db->exec("INSERT INTO test007 VALUES('A', 'A')");
$db->exec("INSERT INTO test007 VALUES('B', 'A')");
$db->exec("INSERT INTO test007 VALUES('C', 'C')");

$stmt = $db->prepare('SELECT id, val from test007');

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_NUM|PDO::FETCH_UNIQUE));

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_ASSOC|PDO::FETCH_UNIQUE));

?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"array(3) {
  ["A"]=>
  array(1) {
    [0]=>
    string(1) "A"
  }
  ["B"]=>
  array(1) {
    [0]=>
    string(1) "A"
  }
  ["C"]=>
  array(1) {
    [0]=>
    string(1) "C"
  }
}
array(3) {
  ["A"]=>
  array(1) {
    ["val"]=>
    string(1) "A"
  }
  ["B"]=>
  array(1) {
    ["val"]=>
    string(1) "A"
  }
  ["C"]=>
  array(1) {
    ["val"]=>
    string(1) "C"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_010() {
    super::Case::new("php_src_lang/pdo_regression_pdo_010.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_010.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE classtypes010(id int NOT NULL PRIMARY KEY, name VARCHAR(10) NOT NULL UNIQUE)');
$db->exec("INSERT INTO classtypes010 VALUES(0, 'stdClass')");
$db->exec("INSERT INTO classtypes010 VALUES(1, 'Test1')");
$db->exec("INSERT INTO classtypes010 VALUES(2, 'Test2')");
$db->exec('CREATE TABLE test010(id int NOT NULL PRIMARY KEY, classtype int, val VARCHAR(10), grp VARCHAR(10))');
$db->exec("INSERT INTO test010 VALUES(1, 0, 'A', 'Group1')");
$db->exec("INSERT INTO test010 VALUES(2, 1, 'B', 'Group1')");
$db->exec("INSERT INTO test010 VALUES(3, 2, 'C', 'Group2')");
$db->exec("INSERT INTO test010 VALUES(4, 3, 'D', 'Group2')");

$stmt = $db->prepare('SELECT classtypes010.name, test010.grp AS grp, test010.id AS id, test010.val AS val FROM test010 LEFT JOIN classtypes010 ON test010.classtype=classtypes010.id');

class Test1
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}

class Test2
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}

class Test3
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}


$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_CLASS|PDO::FETCH_CLASSTYPE|PDO::FETCH_GROUP, 'Test3'));

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_CLASS|PDO::FETCH_CLASSTYPE|PDO::FETCH_UNIQUE, 'Test3'));

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"Test1::__construct()
Test2::__construct()
Test3::__construct()
array(2) {
  ["Group1"]=>
  array(2) {
    [0]=>
    object(stdClass)#@ID3@ (2) {
      ["id"]=>
      string(1) "1"
      ["val"]=>
      string(1) "A"
    }
    [1]=>
    object(Test1)#@ID4@ (2) {
      ["id"]=>
      string(1) "2"
      ["val"]=>
      string(1) "B"
    }
  }
  ["Group2"]=>
  array(2) {
    [0]=>
    object(Test2)#@ID5@ (2) {
      ["id"]=>
      string(1) "3"
      ["val"]=>
      string(1) "C"
    }
    [1]=>
    object(Test3)#@ID6@ (2) {
      ["id"]=>
      string(1) "4"
      ["val"]=>
      string(1) "D"
    }
  }
}
Test1::__construct()
Test2::__construct()
Test3::__construct()
array(2) {
  ["Group1"]=>
  object(Test1)#@ID5@ (2) {
    ["id"]=>
    string(1) "2"
    ["val"]=>
    string(1) "B"
  }
  ["Group2"]=>
  object(Test3)#@ID4@ (2) {
    ["id"]=>
    string(1) "4"
    ["val"]=>
    string(1) "D"
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_014() {
    super::Case::new(
        "php_src_lang/pdo_regression_pdo_014.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_014.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE test014(id int NOT NULL PRIMARY KEY, val VARCHAR(10), grp VARCHAR(10))');
$db->exec("INSERT INTO test014 VALUES(1, 'A', 'Group1')");
$db->exec("INSERT INTO test014 VALUES(2, 'B', 'Group2')");
$SELECT = 'SELECT val, grp FROM test014';

class TestClass
{
    public $val;
    public $grp;

    function __construct($name = 'N/A')
    {
        echo __METHOD__ . "($name)\n";
    }
}

$stmt = $db->query($SELECT, PDO::FETCH_CLASS, TestClass::class, array('WOW'));

$it = new IteratorIterator($stmt); /* check if we can convert that thing */

/*** HINT: If YOU plan to do so remember not to call rewind() -> see below ***/

foreach($it as $data)
{
    var_dump($data);
}

$it->next();              /* must be allowed */
var_dump($it->current()); /* must return NULL */
var_dump($it->valid());   /* must return false */

class PDOStatementAggregate extends PDOStatement implements IteratorAggregate
{
    private function __construct()
    {
        echo __METHOD__ . "\n";
        $this->setFetchMode(PDO::FETCH_NUM);
        /* default fetch mode is BOTH, so we see if the ctor can overwrite that */
    }

    function getIterator(): Iterator
    {
        echo __METHOD__ . "\n";
        $this->execute();
        return new IteratorIterator($this, 'PDOStatement');
    }
}

$stmt = $db->prepare($SELECT, array(PDO::ATTR_STATEMENT_CLASS=>array('PDOStatementAggregate')));

foreach($stmt as $data)
{
    var_dump($data);
}

?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"TestClass::__construct(WOW)
object(TestClass)#@ID5@ (2) {
  ["val"]=>
  string(1) "A"
  ["grp"]=>
  string(6) "Group1"
}
TestClass::__construct(WOW)
object(TestClass)#@ID9@ (2) {
  ["val"]=>
  string(1) "B"
  ["grp"]=>
  string(6) "Group2"
}
NULL
bool(false)
PDOStatementAggregate::__construct
PDOStatementAggregate::getIterator
array(2) {
  [0]=>
  string(1) "A"
  [1]=>
  string(6) "Group1"
}
array(2) {
  [0]=>
  string(1) "B"
  [1]=>
  string(6) "Group2"
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_030() {
    super::Case::new("php_src_lang/pdo_regression_pdo_030.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_030.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';

$data = array(
    array('10', 'Abc', 'zxy'),
    array('20', 'Def', 'wvu'),
    array('30', 'Ghi', 'tsr'),
);

class PDOStatementX extends PDOStatement
{
    public $dbh;

    protected function __construct($dbh)
    {
        $this->dbh = $dbh;
        $this->setFetchMode(PDO::FETCH_ASSOC);
        echo __METHOD__ . "()\n";
    }

    function __destruct()
    {
        echo __METHOD__ . "()\n";
    }

    function execute($params = array()): bool
    {
        echo __METHOD__ . "()\n";
        parent::execute();
    }
}

class PDODatabase extends PDO
{
    function __destruct()
    {
        echo __METHOD__ . "()\n";
    }

    function query($sql, ...$rest): PDOStatement|false
    {
        echo __METHOD__ . "()\n";
        return parent::query($sql);
    }
}

$db = PDOTest::factory('PDODatabase');
var_dump(get_class($db));

$db->exec('CREATE TABLE test030(id INT NOT NULL PRIMARY KEY, val VARCHAR(10), val2 VARCHAR(16))');

$stmt = $db->prepare("INSERT INTO test030 VALUES(?, ?, ?)");
var_dump(get_class($stmt));
foreach ($data as $row) {
    $stmt->execute($row);
}

unset($stmt);

echo "===QUERY===\n";

var_dump($db->getAttribute(PDO::ATTR_STATEMENT_CLASS));
$db->setAttribute(PDO::ATTR_STATEMENT_CLASS, array('PDOStatementx', array($db)));
var_dump($db->getAttribute(PDO::ATTR_STATEMENT_CLASS));
try {
    $db->setAttribute(PDO::ATTR_STATEMENT_CLASS, [PDOStatement::class, 'invalid-args']);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), PHP_EOL;
}
var_dump($db->getAttribute(PDO::ATTR_STATEMENT_CLASS));
try {
    $db->prepare('SELECT * FROM test030', [PDO::ATTR_STATEMENT_CLASS => [PDOStatement::class, 'invalid-args']]);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), PHP_EOL;
}
$stmt = $db->query('SELECT * FROM test030');
var_dump(get_class($stmt));
var_dump(get_class($stmt->dbh));

echo "===FOREACH===\n";

foreach($stmt as $obj) {
    var_dump($obj);
}

echo "===DONE===\n";
exit(0);
?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"string(11) "PDODatabase"
string(12) "PDOStatement"
===QUERY===
array(1) {
  [0]=>
  string(12) "PDOStatement"
}
array(2) {
  [0]=>
  string(13) "PDOStatementX"
  [1]=>
  array(1) {
    [0]=>
    object(PDODatabase)#@ID1@ (0) {
    }
  }
}
TypeError: PDO::setAttribute(): Argument #2 ($value) PDO::ATTR_STATEMENT_CLASS constructor_args must be of type ?array, string given
array(2) {
  [0]=>
  string(13) "PDOStatementX"
  [1]=>
  array(1) {
    [0]=>
    object(PDODatabase)#@ID1@ (0) {
    }
  }
}
TypeError: PDO::ATTR_STATEMENT_CLASS constructor_args must be of type ?array, string given
PDODatabase::query()
PDOStatementX::__construct()
string(13) "PDOStatementX"
string(11) "PDODatabase"
===FOREACH===
array(3) {
  ["id"]=>
  string(2) "10"
  ["val"]=>
  string(3) "Abc"
  ["val2"]=>
  string(3) "zxy"
}
array(3) {
  ["id"]=>
  string(2) "20"
  ["val"]=>
  string(3) "Def"
  ["val2"]=>
  string(3) "wvu"
}
array(3) {
  ["id"]=>
  string(2) "30"
  ["val"]=>
  string(3) "Ghi"
  ["val2"]=>
  string(3) "tsr"
}
===DONE===
PDOStatementX::__destruct()
PDODatabase::__destruct()
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_035() {
    super::Case::new(
        "php_src_lang/pdo_regression_pdo_035.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_035.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

const TABLE_NAME = 'test_pdo_35_pdo_row';
$db->exec('CREATE TABLE ' . TABLE_NAME .' (id int, name varchar(10))');
$db->exec('INSERT INTO ' . TABLE_NAME .' VALUES (23, \'0\')');

$stmt = $db->prepare('SELECT id, name FROM ' . TABLE_NAME);
$stmt->execute();
$result = $stmt->fetch(PDO::FETCH_LAZY);

var_dump($result);
var_dump(get_parent_class($result));

foreach ([0, "0", "id", "name", 1] as $offset) {
    echo 'Offset: ', var_export($offset), PHP_EOL;
    $offsetRef = &$offset;

    echo 'Dimension:', PHP_EOL;
    echo 'Isset:', PHP_EOL;
    var_dump(isset($result[$offset]));
    var_dump(isset($result[$offsetRef]));
    echo 'Empty:', PHP_EOL;
    var_dump(empty($result[$offset]));
    var_dump(empty($result[$offsetRef]));
    echo 'Null coalesce:', PHP_EOL;
    var_dump($result[$offset] ?? "default");
    var_dump($result[$offsetRef] ?? "default");
    echo 'Read:', PHP_EOL;
    var_dump($result[$offset]);
    var_dump($result[$offsetRef]);
    echo 'Property:', PHP_EOL;
    echo 'Isset:', PHP_EOL;
    var_dump(isset($result->{$offset}));
    var_dump(isset($result->{$offsetRef}));
    echo 'Empty:', PHP_EOL;
    var_dump(empty($result->{$offset}));
    var_dump(empty($result->{$offsetRef}));
    echo 'Null coalesce:', PHP_EOL;
    var_dump($result->{$offset} ?? "default");
    var_dump($result->{$offsetRef} ?? "default");
    echo 'Read:', PHP_EOL;
    var_dump($result->{$offset});
    var_dump($result->{$offsetRef});
}

echo 'Errors:', PHP_EOL;
try {
    $result[0] = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $result[] = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $refResult = &$result[0];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $refResult = &$result[];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    unset($result[0]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $result->foo = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    unset($result->foo);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"object(PDORow)#@ID3@ (3) {
  ["queryString"]=>
  string(40) "SELECT id, name FROM test_pdo_35_pdo_row"
  ["id"]=>
  string(2) "23"
  ["name"]=>
  string(1) "0"
}
bool(false)
Offset: 0
Dimension:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Property:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Offset: '0'
Dimension:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Property:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Offset: 'id'
Dimension:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Property:
Isset:
bool(true)
bool(true)
Empty:
bool(false)
bool(false)
Null coalesce:
string(2) "23"
string(2) "23"
Read:
string(2) "23"
string(2) "23"
Offset: 'name'
Dimension:
Isset:
bool(true)
bool(true)
Empty:
bool(true)
bool(true)
Null coalesce:
string(1) "0"
string(1) "0"
Read:
string(1) "0"
string(1) "0"
Property:
Isset:
bool(true)
bool(true)
Empty:
bool(true)
bool(true)
Null coalesce:
string(1) "0"
string(1) "0"
Read:
string(1) "0"
string(1) "0"
Offset: 1
Dimension:
Isset:
bool(true)
bool(true)
Empty:
bool(true)
bool(true)
Null coalesce:
string(1) "0"
string(1) "0"
Read:
string(1) "0"
string(1) "0"
Property:
Isset:
bool(true)
bool(true)
Empty:
bool(true)
bool(true)
Null coalesce:
string(1) "0"
string(1) "0"
Read:
string(1) "0"
string(1) "0"
Errors:
Cannot write to PDORow offset
Cannot append to PDORow offset

Notice: Indirect modification of overloaded element of PDORow has no effect in @SCRIPT@ on line 62
Cannot append to PDORow offset
Cannot unset PDORow offset
Cannot write to PDORow property
Cannot unset PDORow property
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_constructor_option_argnum() {
    super::Case::new("php_src_lang/pdo_regression_pdo_constructor_option_argnum.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_constructor_option_argnum.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';

foreach ([false, true] as $useConnectMethod) {
    foreach ([[PDO::ATTR_ERRMODE => 999], [PDO::ATTR_STATEMENT_CLASS => 'PDOStatement']] as $options) {
        putenv("PDOTEST_ATTR=" . serialize($options));
        try {
            PDOTest::factory(PDO::class, $useConnectMethod);
        } catch (Error $e) {
            echo $e::class, ": ", $e->getMessage(), "\n";
        }
    }

    putenv("PDOTEST_ATTR=" . serialize([PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_NUM]));
    $db = PDOTest::factory(PDO::class, $useConnectMethod);
    var_dump($db->getAttribute(PDO::ATTR_DEFAULT_FETCH_MODE) === PDO::FETCH_NUM);
}
?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"ValueError: PDO::__construct(): Argument #4 ($options) Error mode must be one of the PDO::ERRMODE_* constants
TypeError: PDO::__construct(): Argument #4 ($options) PDO::ATTR_STATEMENT_CLASS value must be of type array, string given
bool(true)
ValueError: PDO::connect(): Argument #4 ($options) Error mode must be one of the PDO::ERRMODE_* constants
TypeError: PDO::connect(): Argument #4 ($options) PDO::ATTR_STATEMENT_CLASS value must be of type array, string given
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_class_ctor_with_named_arguments() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_class_ctor_with_named_arguments.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_class_ctor_with_named_arguments.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_class_ctor_named(id int NOT NULL PRIMARY KEY, val VARCHAR(10), val2 VARCHAR(10))');
$db->exec("INSERT INTO pdo_fetch_class_ctor_named VALUES(1, 'A', 'AA')");
$db->exec("INSERT INTO pdo_fetch_class_ctor_named VALUES(2, 'B', 'BB')");
$db->exec("INSERT INTO pdo_fetch_class_ctor_named VALUES(3, 'C', 'CC')");

$stmt = $db->prepare('SELECT id, val, val2 from pdo_fetch_class_ctor_named');

class TestBase
{
    public $id;
    protected $val;
    private $val2;

    public function __construct(string $a, string $b) {
        echo 'Value of $a: ', $a, PHP_EOL,
            'Value of $b: ', $b, PHP_EOL;
    }
}
$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_CLASS, 'TestBase', ['b' => 'My key is B', 'a' => 'My key is A']));

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"Value of $a: My key is A
Value of $b: My key is B
Value of $a: My key is A
Value of $b: My key is B
Value of $a: My key is A
Value of $b: My key is B
array(3) {
  [0]=>
  object(TestBase)#@ID3@ (3) {
    ["id"]=>
    string(1) "1"
    ["val":protected]=>
    string(1) "A"
    ["val2":"TestBase":private]=>
    string(2) "AA"
  }
  [1]=>
  object(TestBase)#@ID4@ (3) {
    ["id"]=>
    string(1) "2"
    ["val":protected]=>
    string(1) "B"
    ["val2":"TestBase":private]=>
    string(2) "BB"
  }
  [2]=>
  object(TestBase)#@ID5@ (3) {
    ["id"]=>
    string(1) "3"
    ["val":protected]=>
    string(1) "C"
    ["val2":"TestBase":private]=>
    string(2) "CC"
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_class_ctor_with_named_arguments_positional_after_named() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_class_ctor_with_named_arguments_positional_after_named.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_class_ctor_with_named_arguments_positional_after_named.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_class_ctor_named_and_positional(id int NOT NULL PRIMARY KEY, val VARCHAR(10), val2 VARCHAR(10))');
$db->exec("INSERT INTO pdo_fetch_class_ctor_named_and_positional VALUES(1, 'A', 'AA')");
$db->exec("INSERT INTO pdo_fetch_class_ctor_named_and_positional VALUES(2, 'B', 'BB')");
$db->exec("INSERT INTO pdo_fetch_class_ctor_named_and_positional VALUES(3, 'C', 'CC')");

$stmt = $db->prepare('SELECT id, val, val2 from pdo_fetch_class_ctor_named_and_positional');

class TestBase
{
    public $id;
    protected $val;
    private $val2;

    public function __construct(string $a, string $b) {
        echo 'Value of $a: ', $a, PHP_EOL,
            'Value of $b: ', $b, PHP_EOL;
    }
}
$stmt->execute();

try {
    var_dump($stmt->fetchAll(PDO::FETCH_CLASS, 'TestBase', ['b' => 'My key is B', 'No key']));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(b"Error: Cannot use positional argument after named argument\n", 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_class_opaque_object() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_class_opaque_object.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_class_opaque_object.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_class_opaque_object(id int NOT NULL PRIMARY KEY, path VARCHAR(10))');
$db->exec("INSERT INTO pdo_fetch_class_opaque_object VALUES(1, 'AA')");
$db->exec("INSERT INTO pdo_fetch_class_opaque_object VALUES(2, 'BB')");
$db->exec("INSERT INTO pdo_fetch_class_opaque_object VALUES(3, 'CC')");

$stmt = $db->prepare('SELECT path FROM pdo_fetch_class_opaque_object');
$stmt->execute();

var_dump($stmt->fetchAll(PDO::FETCH_CLASS, 'Directory', []));
?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"array(3) {
  [0]=>
  object(Directory)#@ID3@ (1) {
    ["path"]=>
    string(2) "AA"
    ["handle"]=>
    uninitialized(mixed)
  }
  [1]=>
  object(Directory)#@ID4@ (1) {
    ["path"]=>
    string(2) "BB"
    ["handle"]=>
    uninitialized(mixed)
  }
  [2]=>
  object(Directory)#@ID5@ (1) {
    ["path"]=>
    string(2) "CC"
    ["handle"]=>
    uninitialized(mixed)
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_func_001() {
    super::Case::new(
        "php_src_lang/pdo_regression_pdo_fetch_func_001.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_func_001.phpt.

require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_function_001(id int NOT NULL PRIMARY KEY, pl_name VARCHAR(10))');
$db->exec("INSERT INTO pdo_fetch_function_001 VALUES (1, 'php')");
$db->exec("INSERT INTO pdo_fetch_function_001 VALUES (2, 'sql')");

echo "Anonymous function:\n";
$st = $db->query('SELECT * FROM pdo_fetch_function_001');
$st->fetchAll(
    PDO::FETCH_FUNC,
    function($x, $y) {
        echo $x, ' ', $y, PHP_EOL;
    }
);

echo "Internal function:\n";
$st = $db->query('SELECT pl_name FROM pdo_fetch_function_001');
var_dump($st->fetchAll(PDO::FETCH_FUNC, 'strtoupper'));

echo "Relative class callable:\n";
class foo {
    public function method($x) {
        return __METHOD__ . "($x)";
    }
}
class bar extends foo {
    public function __construct($db) {
        $st = $db->query('SELECT * FROM pdo_fetch_function_001');
        var_dump($st->fetchAll(PDO::FETCH_FUNC, [$this, 'parent::method']));
    }

    static public function factory($x, $y) {
        return __METHOD__ . "($x, $y)";
    }
}

$bar = new bar($db);

echo '["bar", "factory"] callable:', "\n";
$st = $db->query('SELECT * FROM pdo_fetch_function_001');
var_dump($st->fetchAll(PDO::FETCH_FUNC, ['bar', 'factory']));

echo '[$bar, "factory"] callable:', "\n";
$st = $db->query('SELECT * FROM pdo_fetch_function_001');
var_dump($st->fetchAll(PDO::FETCH_FUNC, [$bar, 'factory']));

echo '"bar::factory" callable:', "\n";
$st = $db->query('SELECT * FROM pdo_fetch_function_001');
var_dump($st->fetchAll(PDO::FETCH_FUNC, 'bar::factory'));

?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"Anonymous function:
1 php
2 sql
Internal function:
array(2) {
  [0]=>
  string(3) "PHP"
  [1]=>
  string(3) "SQL"
}
Relative class callable:

Deprecated: Callables of the form ["bar", "parent::method"] are deprecated in @SCRIPT@ on line 34
array(2) {
  [0]=>
  string(14) "foo::method(1)"
  [1]=>
  string(14) "foo::method(2)"
}
["bar", "factory"] callable:
array(2) {
  [0]=>
  string(20) "bar::factory(1, php)"
  [1]=>
  string(20) "bar::factory(2, sql)"
}
[$bar, "factory"] callable:
array(2) {
  [0]=>
  string(20) "bar::factory(1, php)"
  [1]=>
  string(20) "bar::factory(2, sql)"
}
"bar::factory" callable:
array(2) {
  [0]=>
  string(20) "bar::factory(1, php)"
  [1]=>
  string(20) "bar::factory(2, sql)"
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_function_incorrect_callables() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_function_incorrect_callables.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_function_incorrect_callables.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_function_incorrect_callable(id int NOT NULL PRIMARY KEY, pl_name VARCHAR(10))');
$db->exec("INSERT INTO pdo_fetch_function_incorrect_callable VALUES (1, 'php')");
$db->exec("INSERT INTO pdo_fetch_function_incorrect_callable VALUES (2, 'sql')");
$stmt = $db->query('SELECT * FROM pdo_fetch_function_incorrect_callable');

class Bar {
    static private function privateStatic($x, $y) {
        return $x;
    }

    public function instanceMethod($x, $y) {
        return $x .'==='. $y;
    }
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, 'nothing'));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, ''));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, NULL));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, 1));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, ['self', 'foo']));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, ['bar', 'instanceMethod']));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, ['bar', 'privateStatic']));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

try {
    var_dump($stmt->fetchAll(PDO::FETCH_FUNC, ['bar', 'nonexistent']));
} catch (\Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), \PHP_EOL;
}

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"TypeError: function "nothing" not found or invalid function name
TypeError: function "" not found or invalid function name
TypeError: PDOStatement::fetchAll(): Argument #2 must be a callable, null given
TypeError: no array or string given
TypeError: cannot access "self" when no class scope is active
TypeError: non-static method Bar::instanceMethod() cannot be called statically
TypeError: cannot access private method Bar::privateStatic()
TypeError: class Bar does not have a method "nonexistent"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_function_with_grouping() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_function_with_grouping.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_function_with_grouping.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_function_with_grouping(id int NOT NULL PRIMARY KEY, val VARCHAR(10), grp VARCHAR(10))');

$db->exec("INSERT INTO pdo_fetch_function_with_grouping VALUES (1, 'A', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_function_with_grouping VALUES (2, 'B', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_function_with_grouping VALUES (3, 'C', 'Group2')");
$db->exec("INSERT INTO pdo_fetch_function_with_grouping VALUES (4, 'D', 'Group2')");

$selectGroupId = $db->prepare('SELECT grp, id, val FROM pdo_fetch_function_with_grouping');

function associateValWithId(int $id, string $value) {
    echo __FUNCTION__, '(', var_export($id, true), ', ', var_export($value, true) , ")\n";
    return "$id => $value";
}

$selectGroupId->execute();
$result = $selectGroupId->fetchAll(PDO::FETCH_FUNC|PDO::FETCH_GROUP, 'associateValWithId');
var_dump($result);

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"associateValWithId(1, 'A')
associateValWithId(2, 'B')
associateValWithId(3, 'C')
associateValWithId(4, 'D')
array(2) {
  ["Group1"]=>
  array(2) {
    [0]=>
    string(6) "1 => A"
    [1]=>
    string(6) "2 => B"
  }
  ["Group2"]=>
  array(2) {
    [0]=>
    string(6) "3 => C"
    [1]=>
    string(6) "4 => D"
  }
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_function_with_unique_and_grouping() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_function_with_unique_and_grouping.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_function_with_unique_and_grouping.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_function_with_uniqueness_and_grouping(id int NOT NULL PRIMARY KEY, val1 VARCHAR(10), val2 VARCHAR(10), grp VARCHAR(10))');
// Firebird does not allow inserting multiple rows with INSERT INTO
$db->exec("INSERT INTO pdo_fetch_function_with_uniqueness_and_grouping VALUES (1, 'A', 'alpha', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_function_with_uniqueness_and_grouping VALUES (2, 'B', 'beta', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_function_with_uniqueness_and_grouping VALUES (3, 'C', 'gamma', 'Group2')");
$db->exec("INSERT INTO pdo_fetch_function_with_uniqueness_and_grouping VALUES (4, 'D', 'delta', 'Group2')");

function to_upper_with_log(string $str): string {
    echo __FUNCTION__, '(', var_export($str, true), ')', PHP_EOL;
    return strtoupper($str);
}

$pdoQuery = $db->prepare('SELECT grp, val2, val1 FROM pdo_fetch_function_with_uniqueness_and_grouping');
$pdoQuery->execute();
$result = $pdoQuery->fetchAll(PDO::FETCH_FUNC|PDO::FETCH_UNIQUE|PDO::FETCH_GROUP, 'to_upper_with_log');
var_dump($result);

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"to_upper_with_log('alpha')
to_upper_with_log('beta')
to_upper_with_log('gamma')
to_upper_with_log('delta')
array(2) {
  ["Group1"]=>
  string(4) "BETA"
  ["Group2"]=>
  string(5) "DELTA"
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_fetch_lazy_as_not_default() {
    super::Case::new("php_src_lang/pdo_regression_pdo_fetch_lazy_as_not_default.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_lazy_as_not_default.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_lazy_as_default_changed(id int NOT NULL PRIMARY KEY, val1 VARCHAR(10), val2 VARCHAR(10), grp VARCHAR(10))');
// Firebird does not allow inserting multiple rows with INSERT INTO
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (1, 'A', 'alpha', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (2, 'B', 'beta', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (3, 'C', 'gamma', 'Group2')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (4, 'D', 'delta', 'Group2')");

function to_upper_with_log(string $str): string {
    echo __FUNCTION__, '(', var_export($str, true), ')', PHP_EOL;
    return strtoupper($str);
}

$pdoQuery = $db->prepare('SELECT val2, val1 FROM pdo_fetch_lazy_as_default_changed');
$pdoQuery->execute();

class Test {
    public $val1;
    public $val2;
}
$o = new Test();

$pdoQuery->setFetchMode(PDO::FETCH_INTO, $o);

var_dump($pdoQuery->fetch());
var_dump($pdoQuery->fetch(PDO::FETCH_LAZY));
var_dump($pdoQuery->fetch());

$another_obj = new stdClass();
var_dump($another_obj);

var_dump($pdoQuery->fetch(PDO::FETCH_LAZY));

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"object(Test)#@ID3@ (2) {
  ["val1"]=>
  string(1) "A"
  ["val2"]=>
  string(5) "alpha"
}
object(PDORow)#@ID4@ (3) {
  ["queryString"]=>
  string(56) "SELECT val2, val1 FROM pdo_fetch_lazy_as_default_changed"
  ["val2"]=>
  string(4) "beta"
  ["val1"]=>
  string(1) "B"
}
object(Test)#@ID3@ (2) {
  ["val1"]=>
  string(1) "C"
  ["val2"]=>
  string(5) "gamma"
}
object(stdClass)#@ID4@ (0) {
}
object(PDORow)#@ID5@ (3) {
  ["queryString"]=>
  string(56) "SELECT val2, val1 FROM pdo_fetch_lazy_as_default_changed"
  ["val2"]=>
  string(5) "delta"
  ["val1"]=>
  string(1) "D"
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_setfetchmode_atomic() {
    super::Case::new(
        "php_src_lang/pdo_regression_pdo_setfetchmode_atomic.php",
        r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_setfetchmode_atomic.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$pdo = PDOTest::factory();

class FetchClass
{
    public int $i;

    public function __construct(public string $marker)
    {
    }
}

$pdo->exec('CREATE TABLE pdo_setfetchmode_atomic (i INT)');
$pdo->exec('INSERT INTO pdo_setfetchmode_atomic (i) VALUES (1)');
$stmt = $pdo->query('SELECT i FROM pdo_setfetchmode_atomic');
$row = new stdClass;
$stmt->setFetchMode(PDO::FETCH_INTO, $row);
try {
    $stmt->setFetchMode(PDO::FETCH_CLASS);
} catch (Throwable $e) {
    echo "into error: ", $e::class, "\n";
}
$r = $stmt->fetch();

echo "into object preserved: ";
var_dump($r === $row);
echo "into value: ", $row->i, "\n";

$stmt = $pdo->query('SELECT i FROM pdo_setfetchmode_atomic');
$stmt->setFetchMode(PDO::FETCH_CLASS, FetchClass::class, ['kept']);
try {
    $stmt->setFetchMode(PDO::FETCH_CLASS);
} catch (Throwable $e) {
    echo "class error: ", $e::class, "\n";
}
$r = $stmt->fetch();

echo "class preserved: ", $r::class, "\n";
echo "constructor argument: ", $r->marker, "\n";
echo "class value: ", $r->i, "\n";
?>
"#,
    )
    .with_script()
    .fixture(
        "pdo/common_regression.inc",
        super::PDO_COMMON_REGRESSION_INC.as_bytes(),
    )
    .check(
        r#"into error: ArgumentCountError
into object preserved: bool(true)
into value: 1
class error: ArgumentCountError
class preserved: FetchClass
constructor argument: kept
class value: 1
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn pdo_regression_pdo_stmt_fetchobject_ctor_args() {
    super::Case::new("php_src_lang/pdo_regression_pdo_stmt_fetchobject_ctor_args.php", r#"<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_stmt_fetchobject_ctor_args.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$table = 'pdo_stmt_fetchobject_ctor_args';
$db->exec("CREATE TABLE {$table} (id INT, label CHAR(1), PRIMARY KEY(id))");
$db->exec("INSERT INTO {$table} (id, label) VALUES (1, 'a')");
$db->exec("INSERT INTO {$table} (id, label) VALUES (2, 'b')");
$db->exec("INSERT INTO {$table} (id, label) VALUES (3, 'c')");

$query = "SELECT id FROM {$table} ORDER BY id ASC";
$stmt = $db->prepare($query);

class Foo {
    public int $a;
    public int $id;

    public function __construct($a) {
        $this->a = $a;
    }
}

class Bar {
    public int $id;
}

$stmt->execute();
try {
    $obj = $stmt->fetchObject(Foo::class);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

$stmt->execute();
try {
    $obj = $stmt->fetchObject(Foo::class, []);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

$stmt->execute();
$obj = $stmt->fetchObject(Foo::class, ["a" => 123]);
var_dump($obj);

$stmt->execute();
$obj = $stmt->fetchObject(Bar::class);
var_dump($obj);

$stmt->execute();
$obj = $stmt->fetchObject(Bar::class, []);
var_dump($obj);

try {
    $stmt->execute();
    $obj = $stmt->fetchObject(Bar::class, ["a" => 123]);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

?>
"#)
        .with_script()
        .fixture("pdo/common_regression.inc", super::PDO_COMMON_REGRESSION_INC.as_bytes())
        .check(r#"ArgumentCountError: Too few arguments to function Foo::__construct(), 0 passed and exactly 1 expected
ArgumentCountError: Too few arguments to function Foo::__construct(), 0 passed and exactly 1 expected
object(Foo)#@ID4@ (2) {
  ["a"]=>
  int(123)
  ["id"]=>
  int(1)
}
object(Bar)#@ID3@ (1) {
  ["id"]=>
  int(1)
}
object(Bar)#@ID4@ (1) {
  ["id"]=>
  int(1)
}
ValueError: PDOStatement::fetchObject(): Argument #2 ($constructorArgs) must be empty when class provided in argument #1 ($class) does not have a constructor
"#.as_bytes(), 0);
}

#[test]
fn phar_extract_permissions() {
    super::Case::new(
        "php_src_lang/phar_extract_permissions.php",
        r#"<?php
$dir = tempnam(sys_get_temp_dir(), 'phar-mode-');
unlink($dir);
mkdir($dir);
$archive = new PharData($dir . '/archive.tar');
foreach (['executable' => 0755, 'private' => 0600] as $name => $mode) {
    $archive[$name] = $name;
    $archive[$name]->chmod($mode);
}
$archive->extractTo($dir . '/out');
foreach (['executable', 'private'] as $name) {
    $path = $dir . '/out/' . $name;
    printf("%o %s\n", fileperms($path) & 0777, file_get_contents($path));
    unlink($path);
}
rmdir($dir . '/out');
unset($archive);
unlink($dir . '/archive.tar');
rmdir($dir);
"#,
    )
    .check(b"755 executable\n600 private\n", 0);
}

#[test]
fn session_regenerate_id_handler_closes_session() {
    super::Case::new("php_src_lang/session_regenerate_id_handler_closes_session.php", r#"<?php
ini_set('session.gc_probability', '0');

ob_start();

class MySessionHandler implements SessionHandlerInterface
{
    private bool $destroyed = false;

    public function open(string $path, string $name): bool
    {
        return true;
    }

    public function close(): bool
    {
        if (!$this->destroyed) {
            $this->destroyed = true;
            session_destroy();
        }
        return true;
    }

    public function read(string $id): string|false
    {
        return '';
    }

    public function write(string $id, string $data): bool
    {
        return true;
    }

    public function destroy(string $id): bool
    {
        return true;
    }

    public function gc(int $max_lifetime): int|false
    {
        return 0;
    }
}

session_set_save_handler(new MySessionHandler(), true);
session_start();

var_dump(session_regenerate_id(false));
var_dump(session_status() === PHP_SESSION_NONE);

?>
"#)
        .check(r#"
Warning: session_destroy(): Cannot call session save handler in a recursive manner in Standard input code on line 19

Warning: session_destroy(): Session object destruction failed in Standard input code on line 19

Warning: session_regenerate_id(): Session ID cannot be regenerated because the save handler closed the session in Standard input code on line 48
bool(false)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn session_regenerate_id_handler_destroys_session() {
    super::Case::new("php_src_lang/session_regenerate_id_handler_destroys_session.php", r#"<?php
ini_set('session.gc_probability', '0');

ob_start();

class MySessionHandler extends SessionHandler
{
    public function destroy(string $id): bool
    {
        session_destroy();
        return true;
    }
}

session_set_save_handler(new MySessionHandler(), true);
session_start();

var_dump(session_regenerate_id(true));
var_dump(session_status() === PHP_SESSION_NONE);

?>
"#)
        .check(r#"
Warning: session_destroy(): Cannot call session save handler in a recursive manner in Standard input code on line 10

Warning: session_destroy(): Session object destruction failed in Standard input code on line 10

Warning: session_regenerate_id(): Session ID cannot be regenerated because the save handler closed the session in Standard input code on line 18
bool(false)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn standard_8514_ftp_mdtm() {
    super::Case::new(
        "php_src_lang/standard_8514_ftp_mdtm.php",
        r#"<?php
// ftp_url_stat_mdtm_no_digits.phpt: a shorter MDTM response must not expose
// digits left in the control buffer by the preceding SIZE response.
if (($argv[1] ?? '') === 'server') {
    $server = stream_socket_server('tcp://127.0.0.1:0');
    echo stream_socket_get_name($server, false), "\n";
    flush();
    $conn = stream_socket_accept($server, 5);
    if (!$conn) exit(1);
    fwrite($conn, "220 ready\r\n");
    while (($line = fgets($conn)) !== false) {
        $cmd = explode(' ', trim($line))[0];
        $reply = match ($cmd) {
            'USER' => '331 password required',
            'PASS' => '230 logged in',
            'CWD' => '550 not a directory',
            'TYPE' => '200 binary',
            'SIZE' => '213 10 bytes (19991005213102)',
            'MDTM' => '213 unknown',
            'QUIT' => '221 bye',
            default => '500 unsupported',
        };
        fwrite($conn, $reply . "\r\n");
        if ($cmd === 'QUIT') break;
    }
    fclose($conn);
    fclose($server);
    exit(0);
}
$process = proc_open([PHP_BINARY, '-n', __FILE__, 'server'], [1 => ['pipe', 'w']], $pipes);
$addr = trim(fgets($pipes[1]));
$stat = stat("ftp://$addr/mdtmnodigits");
var_dump($stat['size'], $stat['mtime']);
fclose($pipes[1]);
var_dump(proc_close($process));
"#,
    )
    .with_script()
    .check(b"int(10)\nint(-1)\nint(0)\n", 0);
}

// The native stack guard is calibrated for optimized frames.
#[cfg(not(debug_assertions))]
#[test]
fn standard_8514_gh24605_var_export_stack_guard() {
    super::Case::new("php_src_lang/standard_8514_gh24605_var_export_stack_guard.php", r#"<?php
if (($argv[1] ?? '') !== 'child') {
    passthru(escapeshellarg(PHP_BINARY) . ' -n -d zend.max_allowed_stack_size=256K ' . escapeshellarg(__FILE__) . ' child', $status);
    exit($status);
}
?>
<?php
function test_export(string $name, mixed $value): void {
    try {
        var_export($value, true);
        echo "$name: NOT GUARDED\n";
    } catch (Error $e) {
        echo $name, ': ', str_contains($e->getMessage(), 'Maximum call stack size')
            ? "guarded\n"
            : "unexpected error\n";
    }
}

$data = 0;
for ($i = 0; $i < 5000; $i++) {
    $data = [$data];
}
test_export('array', $data);

// Detach the nested arrays without recursively destroying them.
while (is_array($data)) {
    $data = $data[0];
}

class StackNode { public ?StackNode $next = null; }
$first = new StackNode();
$node = $first;
for ($i = 0; $i < 5000; $i++) {
    $node->next = new StackNode();
    $node = $node->next;
}
test_export('object', $first);

// Break the chain iteratively to avoid teardown recursion.
$node = $first;
while ($node !== null) {
    $next = $node->next;
    $node->next = null;
    $node = $next;
}
?>
<?php echo var_export(["shallow" => 1], true), "\n"; ?>
"#)
        .with_script()
        .check(b"array: guarded\nobject: guarded\narray (\n  'shallow' => 1,\n)\n", 0);
}

#[test]
fn standard_8514_gh24616() {
    super::Case::new(
        "php_src_lang/standard_8514_gh24616.php",
        r#"<?php
$srv = stream_socket_server("tcp://127.0.0.1:0");
$name = stream_socket_get_name($srv, false);
$port = (int) substr($name, strrpos($name, ':') + 1);
$bad = $port + 65536;

var_dump(@stream_socket_client("tcp://127.0.0.1:$bad", $errno, $errstr));
var_dump($errstr === "Failed to parse port of address \"127.0.0.1:$bad\"");
var_dump(@fsockopen("127.0.0.1", $bad));
var_dump(@stream_socket_client("tcp://[::1]:$bad"));
var_dump(@stream_socket_client("tcp://127.0.0.1:-1"));
var_dump(@stream_socket_client("tcp://127.0.0.1:99999999999999999999"));
var_dump(@stream_socket_server("tcp://127.0.0.1:65536"));

$udp = stream_socket_server("udp://127.0.0.1:0", $errno, $errstr, STREAM_SERVER_BIND);
$name = stream_socket_get_name($udp, false);
$bad = (int) substr($name, strrpos($name, ':') + 1) + 65536;
$client = stream_socket_client("udp://127.0.0.1:1");
var_dump(@stream_socket_sendto($client, "x", 0, "127.0.0.1:$bad"));

/* Valid ports still work */
$c = stream_socket_client("tcp://127.0.0.1:$port");
var_dump(stream_socket_get_name($c, true) === "127.0.0.1:$port");
?>
"#,
    )
    .check(
        r#"bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_glob_bracket_negation() {
    super::Case::new("php_src_lang/standard_8514_glob_bracket_negation.php", r#"<?php
$dir = __DIR__ . '/glob_bracket_negation';
@mkdir($dir);
foreach (['a', 'b', 'c', '^', '!'] as $name) {
    touch("$dir/$name");
}

foreach (['[!a]', '[^a]', '[!a-b]', '[^a-b]', '[!]a]', '[^]a]', '[a^]'] as $pattern) {
    echo $pattern, ': ', implode(' ', array_map('basename', glob("$dir/$pattern"))), "\n";
}
?>

<?php
$dir = __DIR__ . '/glob_bracket_negation';
foreach (['a', 'b', 'c', '^', '!'] as $name) {
    @unlink("$dir/$name");
}
@rmdir($dir);
?>
"#)
        .with_script()
        .check(b"[!a]: ! ^ b c\n[^a]: ! ^ b c\n[!a-b]: ! ^ c\n[^a-b]: ! ^ c\n[!]a]: ! ^ b c\n[^]a]: ! ^ b c\n[a^]: ^ a\n\n", 0);
}

#[test]
fn standard_8514_http_userinfo() {
    super::Case::new("php_src_lang/standard_8514_http_userinfo.php", r#"<?php
// Extracted behavior of http_redirect_userinfo_whatwg_decode.phpt, with a
// local child server instead of the php-src ServerClientTestCase helper.
if (($argv[1] ?? '') === 'server') {
    $server = stream_socket_server('tcp://127.0.0.1:0');
    $addr = stream_socket_get_name($server, false);
    echo $addr, "\n";
    flush();
    $locations = ["http://+@$addr/b", "http://a:+@$addr/d"];
    for ($n = 0; $n < 4; $n++) {
        $conn = stream_socket_accept($server, 5);
        if (!$conn) exit(1);
        $auth = '';
        fgets($conn);
        while (($line = trim(fgets($conn))) !== '') {
            if (stripos($line, 'Authorization:') === 0) $auth = $line;
        }
        if ($n % 2 === 0) {
            fwrite($conn, "HTTP/1.1 302 Found\r\nLocation: {$locations[$n / 2]}\r\nContent-Length: 0\r\n\r\n");
        } else {
            fwrite($conn, "HTTP/1.1 200 OK\r\nContent-Length: " . strlen($auth) . "\r\n\r\n$auth");
        }
        fclose($conn);
    }
    fclose($server);
    exit(0);
}
$process = proc_open([PHP_BINARY, '-n', __FILE__, 'server'], [1 => ['pipe', 'w']], $pipes);
$addr = trim(fgets($pipes[1]));
$ctx = stream_context_create(['http' => ['follow_location' => 1, 'uri_parser_class' => Uri\WhatWg\Url::class]]);
foreach (['a', 'c'] as $path) {
    echo file_get_contents("http://$addr/$path", false, $ctx), "\n";
    var_dump(bin2hex(chr(43)));
}
fclose($pipes[1]);
var_dump(proc_close($process));
"#)
        .with_script()
        .check(b"Authorization: Basic IDo=\nstring(2) \"2b\"\nAuthorization: Basic YTog\nstring(2) \"2b\"\nint(0)\n", 0);
}

#[test]
fn standard_8514_shutdown_oom() {
    super::Case::new(
        "php_src_lang/standard_8514_shutdown_oom.php",
        r#"<?php
// GH-14643: an OOM raised between shutdown callbacks must be reported.
// Allocation sizes and source locations depend on the allocator; compare the
// number of fatal reports and exit status, not those incidental numbers.
if (($argv[1] ?? '') !== 'child') {
    exec(escapeshellarg(PHP_BINARY) . ' -n -d memory_limit=128M -d fatal_error_backtraces=0 '
        . escapeshellarg(__FILE__) . ' child 2>&1', $output, $status);
    var_dump(preg_match_all('/Fatal error: Allowed memory size/', implode("\n", $output)));
    var_dump($status);
    exit;
}
class Logger {
    public function __construct() {
        register_shutdown_function(function () {
            $this->flush();
            register_shutdown_function([$this, 'flush'], true);
        });
    }
    public function flush($final = false) {}
}
while (true) { $a = new Logger(); }
"#,
    )
    .with_script()
    .check(b"int(2)\nint(255)\n", 0);
}

#[test]
fn standard_8514_user_filter_feed_me_across_reads() {
    super::Case::new(
        "php_src_lang/standard_8514_user_filter_feed_me_across_reads.php",
        r#"<?php
class defer extends php_user_filter {
    public function filter($in, $out, &$consumed, bool $closing): int {
        $data = '';
        while ($b = stream_bucket_make_writeable($in)) { $data .= $b->data; }
        if (!$closing && strlen($data) < 8) {
            if ($data !== '') {
                stream_bucket_prepend($in, stream_bucket_new($this->stream, $data));
            }
            return PSFS_FEED_ME;
        }
        stream_bucket_append($out, stream_bucket_new($this->stream, "[" . $data . "]"));
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
[$r, $w] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
stream_set_blocking($r, false);
stream_filter_append($r, "defer", STREAM_FILTER_READ);
fwrite($w, "abc");
var_dump(fread($r, 100));
fwrite($w, "defgh");
var_dump(fread($r, 100));
fwrite($w, "xy");
var_dump(fread($r, 100));
fclose($r);
fclose($w);
?>
"#,
    )
    .check(
        b"string(0) \"\"\nstring(10) \"[abcdefgh]\"\nstring(0) \"\"\n",
        0,
    );
}

#[test]
fn standard_8514_user_filter_feed_me_chained() {
    super::Case::new(
        "php_src_lang/standard_8514_user_filter_feed_me_chained.php",
        r#"<?php
class defer extends php_user_filter {
    private int $calls = 0;
    public function filter($in, $out, &$consumed, bool $closing): int {
        $this->calls++;
        $buckets = [];
        while ($b = stream_bucket_make_writeable($in)) { $buckets[] = $b; }
        if ($this->calls < 3) {
            foreach (array_reverse($buckets) as $b) { stream_bucket_prepend($in, $b); }
            return PSFS_FEED_ME;
        }
        foreach ($buckets as $b) { stream_bucket_append($out, $b); }
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_chained.bin";
file_put_contents($f, str_repeat("a", 8192) . str_repeat("b", 8192) . str_repeat("c", 8192));
$fp = fopen($f, 'r');
stream_filter_append($fp, "string.rot13", STREAM_FILTER_READ);
stream_filter_append($fp, "defer", STREAM_FILTER_READ);
$data = stream_get_contents($fp);
fclose($fp);
var_dump($data === str_repeat("n", 8192) . str_repeat("o", 8192) . str_repeat("p", 8192));
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_chained.bin");
?>
"#,
    )
    .with_script()
    .check(b"bool(true)\n\n", 0);
}

#[test]
fn standard_8514_user_filter_feed_me_closing_warning() {
    super::Case::new("php_src_lang/standard_8514_user_filter_feed_me_closing_warning.php", r#"<?php
class defer extends php_user_filter {
    public function filter($in, $out, &$consumed, bool $closing): int {
        $buckets = [];
        while ($b = stream_bucket_make_writeable($in)) { $buckets[] = $b; $consumed += $b->datalen; }
        foreach (array_reverse($buckets) as $b) { stream_bucket_prepend($in, $b); }
        return PSFS_FEED_ME;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_closing_warning.bin";
$fp = fopen($f, 'w');
stream_filter_append($fp, "defer", STREAM_FILTER_WRITE);
var_dump(fwrite($fp, "hello"));
fclose($fp);
var_dump(file_get_contents($f));
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_closing_warning.bin");
?>
"#)
        .with_script()
        .check(r#"int(5)

Warning: fclose(): Unprocessed filter buckets remaining on input brigade in @SCRIPT@ on line 15
string(0) ""

"#.as_bytes(), 0);
}

#[test]
fn standard_8514_user_filter_feed_me_keeps_input() {
    super::Case::new(
        "php_src_lang/standard_8514_user_filter_feed_me_keeps_input.php",
        r#"<?php
class defer extends php_user_filter {
    private int $calls = 0;
    public function filter($in, $out, &$consumed, bool $closing): int {
        $this->calls++;
        $buckets = [];
        while ($b = stream_bucket_make_writeable($in)) { $buckets[] = $b; }
        if ($this->calls < 3) {
            foreach ($buckets as $b) { stream_bucket_prepend($in, $b); }
            return PSFS_FEED_ME;
        }
        foreach ($buckets as $b) { stream_bucket_append($out, $b); }
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_keeps_input.bin";
file_put_contents($f, str_repeat("a", 8192) . str_repeat("b", 8192) . str_repeat("c", 8192));
$fp = fopen($f, 'r');
stream_filter_append($fp, "defer", STREAM_FILTER_READ);
var_dump(strlen(stream_get_contents($fp)));
fclose($fp);
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_keeps_input.bin");
?>
"#,
    )
    .with_script()
    .check(b"int(24576)\n\n", 0);
}

#[test]
fn standard_8514_user_filter_feed_me_read_closing() {
    super::Case::new(
        "php_src_lang/standard_8514_user_filter_feed_me_read_closing.php",
        r#"<?php
class defer extends php_user_filter {
    public function filter($in, $out, &$consumed, bool $closing): int {
        $data = '';
        while ($b = stream_bucket_make_writeable($in)) { $data .= $b->data; }
        if (!$closing) {
            stream_bucket_prepend($in, stream_bucket_new($this->stream, $data));
            return PSFS_FEED_ME;
        }
        stream_bucket_append($out, stream_bucket_new($this->stream, "[" . $data . "]"));
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_read_closing.bin";
file_put_contents($f, "abcdefghij");
$fp = fopen($f, 'r');
stream_set_chunk_size($fp, 4);
stream_filter_append($fp, "defer", STREAM_FILTER_READ);
var_dump(stream_get_contents($fp));
fclose($fp);
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_read_closing.bin");
?>
"#,
    )
    .with_script()
    .check(b"string(12) \"[abcdefghij]\"\n\n", 0);
}

#[test]
fn standard_8514_user_filter_feed_me_untouched_input() {
    super::Case::new("php_src_lang/standard_8514_user_filter_feed_me_untouched_input.php", r#"<?php
class defer extends php_user_filter {
    private int $calls = 0;
    public function filter($in, $out, &$consumed, bool $closing): int {
        $this->calls++;
        if ($this->calls < 3) {
            return PSFS_FEED_ME;
        }
        while ($b = stream_bucket_make_writeable($in)) {
            stream_bucket_append($out, $b);
        }
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_untouched_input.bin";
file_put_contents($f, str_repeat("a", 8192) . str_repeat("b", 8192) . str_repeat("c", 8192));
$fp = fopen($f, 'r');
stream_filter_append($fp, "defer", STREAM_FILTER_READ);
$data = stream_get_contents($fp);
fclose($fp);
var_dump(strlen($data), substr_count($data, "a"), substr_count($data, "b"), substr_count($data, "c"));
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_untouched_input.bin");
?>
"#)
        .with_script()
        .check(b"int(24576)\nint(8192)\nint(8192)\nint(8192)\n\n", 0);
}

#[test]
fn standard_8514_user_filter_feed_me_write() {
    super::Case::new(
        "php_src_lang/standard_8514_user_filter_feed_me_write.php",
        r#"<?php
class defer extends php_user_filter {
    private int $kept = 0;
    public function filter($in, $out, &$consumed, bool $closing): int {
        $data = '';
        while ($b = stream_bucket_make_writeable($in)) { $data .= $b->data; }
        /* the bytes kept back from the previous call were already reported as consumed */
        $consumed += strlen($data) - $this->kept;
        if (!$closing && strlen($data) < 8) {
            $this->kept = strlen($data);
            stream_bucket_prepend($in, stream_bucket_new($this->stream, $data));
            return PSFS_FEED_ME;
        }
        $this->kept = 0;
        stream_bucket_append($out, stream_bucket_new($this->stream, "[" . $data . "]"));
        return PSFS_PASS_ON;
    }
}
stream_filter_register("defer", "defer");
$f = __DIR__ . "/user_filter_feed_me_write.bin";
$fp = fopen($f, 'w');
stream_filter_append($fp, "defer", STREAM_FILTER_WRITE);
var_dump(fwrite($fp, "abc"), fwrite($fp, "def"), fwrite($fp, "ghi"), fwrite($fp, "jk"));
fclose($fp);
var_dump(file_get_contents($f));
?>

<?php
@unlink(__DIR__ . "/user_filter_feed_me_write.bin");
?>
"#,
    )
    .with_script()
    .check(
        b"int(3)\nint(3)\nint(3)\nint(2)\nstring(15) \"[abcdefghi][jk]\"\n\n",
        0,
    );
}

#[cfg(all(feature = "ext-openssl", feature = "ext-mysqli"))]
#[test]
fn standard_8514_version() {
    super::Case::new(
        "php_src_lang/standard_8514_version.php",
        r#"<?php
var_dump(PHP_VERSION, PHP_VERSION_ID, PHP_MAJOR_VERSION, PHP_MINOR_VERSION,
    PHP_RELEASE_VERSION, PHP_EXTRA_VERSION, phpversion(), zend_version());
foreach (['standard', 'openssl', 'mysqli', 'tokenizer'] as $extension) {
    var_dump(phpversion($extension));
}
var_dump(DEFAULT_INCLUDE_PATH, get_include_path());
"#,
    )
    .check(
        r#"string(10) "8.5.14-dev"
int(80514)
int(8)
int(5)
int(14)
string(4) "-dev"
string(10) "8.5.14-dev"
string(10) "4.5.14-dev"
string(10) "8.5.14-dev"
string(10) "8.5.14-dev"
string(10) "8.5.14-dev"
string(10) "8.5.14-dev"
string(2) ".:"
string(2) ".:"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_array_sum_objects_operation_no_cast_ffi() {
    super::Case::new(
        "php_src_lang/standard_array_sum_objects_operation_no_cast_FFI.php",
        r#"<?php
// requires: ffi

$x = FFI::cdef()->new("int[2]");
$x[0] = 10;
$x[1] = 25;

$input = [$x, 1];

echo "array_sum() version:\n";
var_dump(array_sum($input));

echo "array_reduce() version:\n";
var_dump(array_reduce($input, fn($carry, $value) => $carry + $value, 0));
?>
"#,
    )
    .check(
        r#"array_sum() version:

Warning: array_sum(): Addition is not supported on type FFI\CData in Standard input code on line 11
int(1)
array_reduce() version:
object(FFI\CData:int32_t*)#@ID4@ (1) {
  [0]=>
  int(25)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_browscap() {
    super::Case::new("php_src_lang/standard_browscap.php", r#"<?php
$path = __DIR__ . '/standard_browscap_fixture.ini';
file_put_contents($path, <<<'INI'
[*]
Browser=Fallback
Frames=yes
[Example*]
Parent=*
Browser=Example
Version=1
[Example+?]
Parent=Example*
Version=2
INI);
$code = <<<'PHP'
foreach (["Example+A", "ExampleXYZ", "unknown"] as $agent) {
    var_dump(get_browser($agent, true));
}
$_SERVER['HTTP_USER_AGENT'] = 'Example+A';
var_dump(get_browser(null, true)['version']);
PHP;
passthru(escapeshellarg(PHP_BINARY) . ' -n -d ' . escapeshellarg('browscap=' . $path) . ' -r ' . escapeshellarg($code));
unlink($path);
"#)
        .with_script()
        .check(r#"array(6) {
  ["browser_name_regex"]=>
  string(14) "~^example\+.$~"
  ["browser_name_pattern"]=>
  string(9) "Example+?"
  ["parent"]=>
  string(8) "Example*"
  ["version"]=>
  string(1) "2"
  ["browser"]=>
  string(7) "Example"
  ["frames"]=>
  string(1) "1"
}
array(6) {
  ["browser_name_regex"]=>
  string(13) "~^example.*$~"
  ["browser_name_pattern"]=>
  string(8) "Example*"
  ["parent"]=>
  string(1) "*"
  ["browser"]=>
  string(7) "Example"
  ["version"]=>
  string(1) "1"
  ["frames"]=>
  string(1) "1"
}
array(4) {
  ["browser_name_regex"]=>
  string(6) "~^.*$~"
  ["browser_name_pattern"]=>
  string(1) "*"
  ["browser"]=>
  string(8) "Fallback"
  ["frames"]=>
  string(1) "1"
}

Warning: get_browser(): HTTP_USER_AGENT variable is not set, cannot determine user agent name in Command line code on line 5

Warning: Trying to access array offset on false in Command line code on line 5
NULL
"#.as_bytes(), 0);
}

#[test]
fn standard_bug70219() {
    super::Case::new("php_src_lang/standard_bug70219.php", r#"<?php
error_reporting(E_ALL & ~E_DEPRECATED);
class obj implements Serializable {
    var $data;
    function serialize() {
        return serialize($this->data);
    }
    function unserialize($data) {
        session_start();
        session_decode($data);
    }
}

$inner = 'ryat|a:1:{i:0;a:1:{i:1;';
$exploit = 'a:2:{i:0;C:3:"obj":'.strlen($inner).':{'.$inner.'}i:1;R:4;}';

$data = unserialize($exploit);

for ($i = 0; $i < 5; $i++) {
    $v[$i] = 'hi'.$i;
}

var_dump($data);
?>
"#)
        .check(r#"
Warning: session_decode(): Failed to decode session object. Session has been destroyed in Standard input code on line 10

Warning: unserialize(): Error at offset 55 of 56 bytes in Standard input code on line 17
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn standard_bug70219_1() {
    super::Case::new("php_src_lang/standard_bug70219_1.php", r#"<?php
ini_set('session.serialize_handler', 'php_serialize');
session_start();

class obj implements Serializable {
    var $data;
    function serialize() {
        return serialize($this->data);
    }
    function unserialize($data) {
        session_decode($data);
    }
}

$inner = 'r:2;';
$exploit = 'a:2:{i:0;C:3:"obj":'.strlen($inner).':{'.$inner.'}i:1;C:3:"obj":'.strlen($inner).':{'.$inner.'}}';

$data = unserialize($exploit);

for ($i = 0; $i < 5; $i++) {
    $v[$i] = 'hi'.$i;
}

var_dump($data);
var_dump($_SESSION);
?>
"#)
        .check(r#"
Deprecated: obj implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary) in Standard input code on line 5
array(2) {
  [0]=>
  object(obj)#@ID1@ (1) {
    ["data"]=>
    NULL
  }
  [1]=>
  object(obj)#@ID2@ (1) {
    ["data"]=>
    NULL
  }
}
object(obj)#@ID1@ (1) {
  ["data"]=>
  NULL
}
"#.as_bytes(), 0);
}

#[test]
fn standard_bug77638_2() {
    super::Case::new(
        "php_src_lang/standard_bug77638_2.php",
        r#"<?php
// requires: ffi
var_export(FFI::cdef()->new('int'));
?>
"#,
    )
    .check(b"\\FFI\\CData::__set_state(array(\n))", 0);
}

#[test]
fn standard_bug81142() {
    super::Case::new(
        "php_src_lang/standard_bug81142.php",
        r#"<?php
$mem0 = memory_get_usage();
$ctr = 0;
unserialize(serialize(["foo_$ctr" => 1]));
$mem1 = memory_get_usage();
var_dump($mem1 - $mem0);
?>
"#,
    )
    .check(b"int(0)\n", 0);
}

#[test]
fn standard_cli_ini() {
    super::Case::new("php_src_lang/standard_cli_ini.php", r#"<?php
$dir = __DIR__ . '/standard_ini_fixture';
mkdir($dir);
file_put_contents($dir . '/loaded.ini', "date.timezone=UTC\n");
file_put_contents($dir . '/0.ini', "date.timezone=Antarctica/McMurdo\n");
$php = escapeshellarg(PHP_BINARY);
$ini = escapeshellarg($dir . '/loaded.ini');
$code = escapeshellarg('var_dump(basename(php_ini_loaded_file()), basename(trim(php_ini_scanned_files())), ini_get("date.timezone"));');
putenv('PHP_INI_SCAN_DIR=' . $dir);
passthru("$php -c $ini -r $code");
passthru("$php -n -r " . escapeshellarg('var_dump(php_ini_loaded_file(), php_ini_scanned_files());'));
$process = proc_open("$php -n", [0 => ['pipe', 'r'], 1 => ['pipe', 'w']], $pipes);
fwrite($pipes[0], '<?php echo "stdin works\n";');
fclose($pipes[0]);
echo stream_get_contents($pipes[1]);
fclose($pipes[1]);
var_dump(proc_close($process));
unlink($dir . '/loaded.ini');
unlink($dir . '/0.ini');
rmdir($dir);
"#)
        .with_script()
        .check(r#"string(10) "loaded.ini"
string(10) "loaded.ini"
string(3) "UTC"
bool(false)
bool(false)
stdin works
int(0)
"#.as_bytes(), 0);
}

#[test]
fn standard_ffi_integer_views() {
    super::Case::new(
        "php_src_lang/standard_ffi_integer_views.php",
        r#"<?php
// requires: ffi
$a = FFI::new('int[3]');
$a[0] = 10;
$a[1] = 20;
$a[2] = 30;
$p = $a + 1;
$q = $p - 1;
$r = 1 + $p;
var_dump($p[0], $q[0], $r[0]);
$p[0] = 42;
var_dump($a[1]);
var_export(FFI::new('int'));
echo "\n";
"#,
    )
    .check(
        r#"
Deprecated: Calling FFI::new() statically is deprecated in Standard input code on line 3
int(20)
int(10)
int(30)
int(42)

Deprecated: Calling FFI::new() statically is deprecated in Standard input code on line 13
\FFI\CData::__set_state(array(
))
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_stream_boundaries() {
    super::Case::new("php_src_lang/standard_stream_boundaries.php", r#"<?php
foreach ([["\0", "ok"], [__DIR__, "bad\0prefix"]] as [$dir, $prefix]) {
    try { tempnam($dir, $prefix); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
$dir = __DIR__ . '/standard_include_fixture';
mkdir($dir);
file_put_contents($dir . '/value.txt', 'include path');
$old = set_include_path($dir);
$f = fopen('value.txt', 'rb', true);
var_dump(stream_get_contents($f));
fclose($f);
// An include path must never turn a remote file:// authority into a local path.
set_error_handler(function ($severity, $message) {
    echo strstr($message, 'Remote host file access not supported') !== false ? "remote rejected\n" : "open failed\n";
    return true;
});
var_dump(fopen('file://standard_include_fixture/value.txt', 'rb', true));
restore_error_handler();
set_include_path($old);
unlink($dir . '/value.txt');
rmdir($dir);

$server = stream_socket_server('udp://127.0.0.1:0', $errno, $errstr, STREAM_SERVER_BIND);
$client = stream_socket_client('udp://' . stream_socket_get_name($server, false));
stream_set_timeout($server, 2);
var_dump(fwrite($client, 'udp'), fread($server, 3));
fclose($client);
fclose($server);
"#)
        .with_script()
        .check(r#"tempnam(): Argument #1 ($directory) must not contain any null bytes
tempnam(): Argument #2 ($prefix) must not contain any null bytes
string(12) "include path"
remote rejected
open failed
bool(false)
int(3)
string(3) "udp"
"#.as_bytes(), 0);
}

#[test]
fn standard_user_filter_no_consume_leak() {
    super::Case::new("php_src_lang/standard_user_filter_no_consume_leak.php", r#"<?php

class noop_filter extends php_user_filter {
	public function filter($in, $out, &$consumed, bool $closing): int {
		return PSFS_PASS_ON;
	}
}

stream_filter_register("noop_filter", "noop_filter");

stream_filter_append(STDOUT, "noop_filter");

$out = fwrite(STDOUT, "Hello\n");
var_dump($out);

?>
"#)
        .check(r#"
Warning: fwrite(): Unprocessed filter buckets remaining on input brigade in Standard input code on line 13
int(0)
"#.as_bytes(), 0);
}
