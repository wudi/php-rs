#[test]
fn decode_errors() {
    super::assert_php(
        r#"<?php
function show($label, $v) {
    echo $label, ": ";
    var_dump($v);
    echo "  -> ", json_last_error(), " ", json_last_error_msg(), "\n";
}

// syntax / scanner errors
$inputs = [
    '', ' ', '{', '}', '[', ']', '[1,]', '{"a":1,}', '{"a" 1}', '{a:1}', "{'a':1}",
    '[1}', '{"a":1]', '{]', '[}', '01', '-', '1.', '1.e5', '.5', '1e', '-0', '-0.0', '1E+2', '1e-2',
    'nul', 'null', 'NULL', 'true', 'True', 'falsey', '"abc', "\"a\x01b\"", "\"tab\there\"", "[1]\x00",
    "\x00", '"\u12"', '"\uZZZZ"', '"\ud800"', '"\udc00\ud800"', '"😀"', '"\u0000"',
    '"\q"', '"\/\b\f\n\r\t\"\\\\"', "\"\xff\"", "\"\xc3\xa9\"", "\xc3\xa9", "\xff", '1 2', '[1] x',
    '  [ 1 , 2 ]  ', "\n\r\t[]", '{"":1}', '{"\u0000ab":1}', '"é€"', '[[[]]]',
    '9223372036854775807', '9223372036854775808', '-9223372036854775808', '-9223372036854775809',
    '12345678901234567890123', '1e400', '-1e400', '0.1', '1.0', '[1.0]',
];
foreach ($inputs as $in) {
    show(json_encode($in, JSON_INVALID_UTF8_SUBSTITUTE), json_decode($in));
}

// assoc and duplicates / numeric keys
var_dump(json_decode('{"a":1,"b":{"c":[1,{"d":2}]},"a":3,"5":"five","05":"oh-five","-1":"neg"}', true));
var_dump(json_decode('{"a":1,"b":{"c":[1,{"d":2}]},"a":3,"5":"five"}'));
var_dump(json_decode('{}', true), json_decode('{}'), json_decode('[]'), json_decode('[]', false));
var_dump(json_decode('{"x":{}}', false, 512, JSON_OBJECT_AS_ARRAY));
var_dump(json_decode('{"x":{}}', null, 512, JSON_OBJECT_AS_ARRAY));
var_dump(json_decode('{"x":{}}', false, 512, JSON_OBJECT_AS_ARRAY));

// bigint
var_dump(json_decode('[12345678901234567890, -12345678901234567890, 1]', true, 512, JSON_BIGINT_AS_STRING));
var_dump(json_decode('{"big":12345678901234567890}', false, 512, JSON_BIGINT_AS_STRING));

// depth
foreach ([1, 2, 3] as $d) {
    show("depth $d", json_decode('[[1]]', true, $d));
    show("depth $d obj", json_decode('{"a":{"b":1}}', true, $d));
    show("depth $d scalar", json_decode('"x"', true, $d));
}
show("depth before syntax", json_decode('[[[[ x', true, 2));
show("mismatch before depth", json_decode('[}', true, 1));
try { json_decode('[]', true, 0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { json_decode('[]', true, -5); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// invalid UTF-8 handling
$bad = "\"a\xffb\xc3\"";
show("bad", json_decode($bad));
show("ignore", json_decode($bad, false, 512, JSON_INVALID_UTF8_IGNORE));
show("substitute", json_decode($bad, false, 512, JSON_INVALID_UTF8_SUBSTITUTE));
show("ignore key", json_decode("{\"k\xff\":1}", true, 512, JSON_INVALID_UTF8_IGNORE));

// error state is reset by a successful call
json_decode('{');
echo json_last_error(), "\n";
json_decode('1');
echo json_last_error(), "\n";

// THROW_ON_ERROR does not touch the global error
json_decode('{');
try {
    json_decode('[1', false, 512, JSON_THROW_ON_ERROR);
} catch (JsonException $e) {
    echo get_class($e), " ", $e->getCode(), " ", $e->getMessage(), "\n";
    var_dump($e instanceof Exception, $e->getPrevious());
}
echo json_last_error(), "\n";
try {
    json_decode('', false, 512, JSON_THROW_ON_ERROR);
} catch (JsonException $e) {
    echo $e->getCode(), " ", $e->getMessage(), "\n";
}

// json_validate
foreach (['{}', '[1,2', '"x"', '', '{"\u0000":1}', "\"\xff\"", '[[1]]'] as $in) {
    var_dump(json_validate($in));
    echo "  ", json_last_error_msg(), "\n";
}
var_dump(json_validate('[[1]]', 1), json_last_error_msg());
var_dump(json_validate("\"\xff\"", 512, JSON_INVALID_UTF8_IGNORE));
try { json_validate('{}', 512, JSON_BIGINT_AS_STRING); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { json_validate('{}', 0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// round trips
$data = ["name" => "Ünïcödé", "list" => [1, 2.5, -3, true, null], "nested" => ["a" => ["b" => ["c" => "deep"]]], "empty" => [], "slash" => "a/b"];
$enc = json_encode($data);
echo $enc, "\n";
var_dump(json_decode($enc, true) === $data);
echo json_encode(json_decode('{"a":[1,{"b":null}],"c":{}}')), "\n";
"#,
        b"\"\": NULL\n  -> 4 Syntax error\n\" \": NULL\n  -> 4 Syntax error\n\"{\": NULL\n  -> 4 Syntax error\n\"}\": NULL\n  -> 4 Syntax error\n\"[\": NULL\n  -> 4 Syntax error\n\"]\": NULL\n  -> 4 Syntax error\n\"[1,]\": NULL\n  -> 4 Syntax error\n\"{\\\"a\\\":1,}\": NULL\n  -> 4 Syntax error\n\"{\\\"a\\\" 1}\": NULL\n  -> 4 Syntax error\n\"{a:1}\": NULL\n  -> 4 Syntax error\n\"{'a':1}\": NULL\n  -> 4 Syntax error\n\"[1}\": NULL\n  -> 2 State mismatch (invalid or malformed JSON)\n\"{\\\"a\\\":1]\": NULL\n  -> 2 State mismatch (invalid or malformed JSON)\n\"{]\": NULL\n  -> 2 State mismatch (invalid or malformed JSON)\n\"[}\": NULL\n  -> 2 State mismatch (invalid or malformed JSON)\n\"01\": NULL\n  -> 4 Syntax error\n\"-\": NULL\n  -> 4 Syntax error\n\"1.\": NULL\n  -> 4 Syntax error\n\"1.e5\": NULL\n  -> 4 Syntax error\n\".5\": NULL\n  -> 4 Syntax error\n\"1e\": NULL\n  -> 4 Syntax error\n\"-0\": int(0)\n  -> 0 No error\n\"-0.0\": float(-0)\n  -> 0 No error\n\"1E+2\": float(100)\n  -> 0 No error\n\"1e-2\": float(0.01)\n  -> 0 No error\n\"nul\": NULL\n  -> 4 Syntax error\n\"null\": NULL\n  -> 0 No error\n\"NULL\": NULL\n  -> 4 Syntax error\n\"true\": bool(true)\n  -> 0 No error\n\"True\": NULL\n  -> 4 Syntax error\n\"falsey\": NULL\n  -> 4 Syntax error\n\"\\\"abc\": NULL\n  -> 3 Control character error, possibly incorrectly encoded\n\"\\\"a\\u0001b\\\"\": NULL\n  -> 3 Control character error, possibly incorrectly encoded\n\"\\\"tab\\there\\\"\": NULL\n  -> 3 Control character error, possibly incorrectly encoded\n\"[1]\\u0000\": NULL\n  -> 3 Control character error, possibly incorrectly encoded\n\"\\u0000\": NULL\n  -> 3 Control character error, possibly incorrectly encoded\n\"\\\"\\\\u12\\\"\": NULL\n  -> 4 Syntax error\n\"\\\"\\\\uZZZZ\\\"\": NULL\n  -> 4 Syntax error\n\"\\\"\\\\ud800\\\"\": NULL\n  -> 10 Single unpaired UTF-16 surrogate in unicode escape\n\"\\\"\\\\udc00\\\\ud800\\\"\": NULL\n  -> 10 Single unpaired UTF-16 surrogate in unicode escape\n\"\\\"\\ud83d\\ude00\\\"\": string(4) \"\xf0\x9f\x98\x80\"\n  -> 0 No error\n\"\\\"\\\\u0000\\\"\": string(1) \"\0\"\n  -> 0 No error\n\"\\\"\\\\q\\\"\": NULL\n  -> 4 Syntax error\n\"\\\"\\\\\\/\\\\b\\\\f\\\\n\\\\r\\\\t\\\\\\\"\\\\\\\\\\\"\": string(8) \"/\x08\x0c\n\r\t\"\\\"\n  -> 0 No error\n\"\\\"\\ufffd\\\"\": NULL\n  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded\n\"\\\"\\u00e9\\\"\": string(2) \"\xc3\xa9\"\n  -> 0 No error\n\"\\u00e9\": NULL\n  -> 4 Syntax error\n\"\\ufffd\": NULL\n  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded\n\"1 2\": NULL\n  -> 4 Syntax error\n\"[1] x\": NULL\n  -> 4 Syntax error\n\"  [ 1 , 2 ]  \": array(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(2)\n}\n  -> 0 No error\n\"\\n\\r\\t[]\": array(0) {\n}\n  -> 0 No error\n\"{\\\"\\\":1}\": object(stdClass)#1 (1) {\n  [\"\"]=>\n  int(1)\n}\n  -> 0 No error\n\"{\\\"\\\\u0000ab\\\":1}\": NULL\n  -> 9 The decoded property name is invalid\n\"\\\"\\u00e9\\u20ac\\\"\": string(5) \"\xc3\xa9\xe2\x82\xac\"\n  -> 0 No error\n\"[[[]]]\": array(1) {\n  [0]=>\n  array(1) {\n    [0]=>\n    array(0) {\n    }\n  }\n}\n  -> 0 No error\n\"9223372036854775807\": int(9223372036854775807)\n  -> 0 No error\n\"9223372036854775808\": float(9.223372036854776E+18)\n  -> 0 No error\n\"-9223372036854775808\": int(-9223372036854775808)\n  -> 0 No error\n\"-9223372036854775809\": float(-9.223372036854776E+18)\n  -> 0 No error\n\"12345678901234567890123\": float(1.2345678901234568E+22)\n  -> 0 No error\n\"1e400\": float(INF)\n  -> 0 No error\n\"-1e400\": float(-INF)\n  -> 0 No error\n\"0.1\": float(0.1)\n  -> 0 No error\n\"1.0\": float(1)\n  -> 0 No error\n\"[1.0]\": array(1) {\n  [0]=>\n  float(1)\n}\n  -> 0 No error\narray(5) {\n  [\"a\"]=>\n  int(3)\n  [\"b\"]=>\n  array(1) {\n    [\"c\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      array(1) {\n        [\"d\"]=>\n        int(2)\n      }\n    }\n  }\n  [5]=>\n  string(4) \"five\"\n  [\"05\"]=>\n  string(7) \"oh-five\"\n  [-1]=>\n  string(3) \"neg\"\n}\nobject(stdClass)#1 (3) {\n  [\"a\"]=>\n  int(3)\n  [\"b\"]=>\n  object(stdClass)#3 (1) {\n    [\"c\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      object(stdClass)#2 (1) {\n        [\"d\"]=>\n        int(2)\n      }\n    }\n  }\n  [\"5\"]=>\n  string(4) \"five\"\n}\narray(0) {\n}\nobject(stdClass)#1 (0) {\n}\narray(0) {\n}\narray(0) {\n}\nobject(stdClass)#3 (1) {\n  [\"x\"]=>\n  object(stdClass)#1 (0) {\n  }\n}\narray(1) {\n  [\"x\"]=>\n  array(0) {\n  }\n}\nobject(stdClass)#1 (1) {\n  [\"x\"]=>\n  object(stdClass)#3 (0) {\n  }\n}\narray(3) {\n  [0]=>\n  string(20) \"12345678901234567890\"\n  [1]=>\n  string(21) \"-12345678901234567890\"\n  [2]=>\n  int(1)\n}\nobject(stdClass)#1 (1) {\n  [\"big\"]=>\n  string(20) \"12345678901234567890\"\n}\ndepth 1: NULL\n  -> 1 Maximum stack depth exceeded\ndepth 1 obj: NULL\n  -> 1 Maximum stack depth exceeded\ndepth 1 scalar: string(1) \"x\"\n  -> 0 No error\ndepth 2: NULL\n  -> 1 Maximum stack depth exceeded\ndepth 2 obj: NULL\n  -> 1 Maximum stack depth exceeded\ndepth 2 scalar: string(1) \"x\"\n  -> 0 No error\ndepth 3: array(1) {\n  [0]=>\n  array(1) {\n    [0]=>\n    int(1)\n  }\n}\n  -> 0 No error\ndepth 3 obj: array(1) {\n  [\"a\"]=>\n  array(1) {\n    [\"b\"]=>\n    int(1)\n  }\n}\n  -> 0 No error\ndepth 3 scalar: string(1) \"x\"\n  -> 0 No error\ndepth before syntax: NULL\n  -> 1 Maximum stack depth exceeded\nmismatch before depth: NULL\n  -> 1 Maximum stack depth exceeded\njson_decode(): Argument #3 ($depth) must be greater than 0\njson_decode(): Argument #3 ($depth) must be greater than 0\nbad: NULL\n  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded\nignore: string(2) \"ab\"\n  -> 0 No error\nsubstitute: string(8) \"a\xef\xbf\xbdb\xef\xbf\xbd\"\n  -> 0 No error\nignore key: array(1) {\n  [\"k\"]=>\n  int(1)\n}\n  -> 0 No error\n4\n0\nJsonException 4 Syntax error\nbool(true)\nNULL\n4\n4 Syntax error\nbool(true)\n  No error\nbool(false)\n  Syntax error\nbool(true)\n  No error\nbool(false)\n  Syntax error\nbool(true)\n  No error\nbool(false)\n  Malformed UTF-8 characters, possibly incorrectly encoded\nbool(true)\n  No error\nbool(false)\nstring(28) \"Maximum stack depth exceeded\"\nbool(true)\njson_validate(): Argument #3 ($flags) must be a valid flag (allowed flags: JSON_INVALID_UTF8_IGNORE)\njson_validate(): Argument #2 ($depth) must be greater than 0\n{\"name\":\"\\u00dcn\\u00efc\\u00f6d\\u00e9\",\"list\":[1,2.5,-3,true,null],\"nested\":{\"a\":{\"b\":{\"c\":\"deep\"}}},\"empty\":[],\"slash\":\"a\\/b\"}\nbool(true)\n{\"a\":[1,{\"b\":null}],\"c\":{}}\n",
        0,
    );
}

#[test]
fn encode() {
    super::assert_php(
        r#"<?php
// scalars and floats (serialize_precision = -1)
foreach ([null, true, false, 0, -1, PHP_INT_MAX, PHP_INT_MIN, 1.0, 0.1, -0.0, 1e25, 1.5e-10, 123456789012345.678, 0.30000000000000004] as $v) {
    echo json_encode($v), " ", json_encode($v, JSON_PRESERVE_ZERO_FRACTION), "\n";
}
ini_set('serialize_precision', 5);
echo json_encode(3.14159265), "\n";
ini_set('serialize_precision', -1);

// strings and escaping flags
$s = "a/b\"c\\d\x08\x0c\n\r\t\x01\x1f<tag>&'amp' é €😀 \u{2028}\u{2029}";
echo json_encode($s), "\n";
echo json_encode($s, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE), "\n";
echo json_encode($s, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_LINE_TERMINATORS), "\n";
echo json_encode($s, JSON_HEX_TAG | JSON_HEX_AMP | JSON_HEX_APOS | JSON_HEX_QUOT), "\n";
echo json_encode(""), json_encode("0"), "\n";

// numeric check
echo json_encode(["1", "1.5", "-3", " 12", "12 ", "1e3", "0x1A", "abc", "1e999", "99999999999999999999", ""], JSON_NUMERIC_CHECK), "\n";
echo json_encode(["12" => "34"], JSON_NUMERIC_CHECK | JSON_FORCE_OBJECT), "\n";

// arrays: list vs map, force object
echo json_encode([]), json_encode([], JSON_FORCE_OBJECT), json_encode([1, 2, 3]), json_encode([1 => 1, 2 => 2]), "\n";
$a = [1, 2, 3];
unset($a[1]);
echo json_encode($a), json_encode(array_values($a)), "\n";
echo json_encode(["a" => 1, "b" => [1, 2], "c" => [], "d" => new stdClass, 5 => null]), "\n";

// pretty print
echo json_encode(["a" => 1, "b" => [1, [2, []], new stdClass], "c" => ["x" => ["y" => "z"]]], JSON_PRETTY_PRINT), "\n";
echo json_encode([[]], JSON_PRETTY_PRINT), "\n";
echo json_encode([], JSON_PRETTY_PRINT | JSON_FORCE_OBJECT), "\n";

// objects: only public, initialized properties
class P {
    public $a = 1;
    protected $b = 2;
    private $c = 3;
    public int $typed;
    public ?int $nullable = null;
    public $arr = ['k' => 'v'];
    function enc() { return json_encode($this); }
}
$p = new P;
echo json_encode($p), "\n";
echo $p->enc(), "\n";
$p->dyn = "dynamic";
$p->{"0"} = "zero";
$p->{""} = "empty";
echo json_encode($p), "\n";
unset($p->a);
echo json_encode($p), "\n";
echo json_encode((object)['x' => 1, 'y' => (object)[]]), "\n";
echo json_encode((object)[1, 2]), "\n";

// JsonSerializable
class J implements JsonSerializable {
    function __construct(private $v) {}
    function jsonSerialize(): mixed { return $this->v; }
}
echo json_encode([new J(1), new J("s"), new J([1, 2]), new J(new J(['n' => true])), new J(null)]), "\n";
class Self_ implements JsonSerializable {
    public $pub = 'p';
    private $priv = 'q';
    function jsonSerialize(): mixed { return $this; }
}
echo json_encode(new Self_), "\n";

// enums
enum Suit: string { case Hearts = 'H'; case Spades = 'S'; }
enum Num: int { case One = 1; }
enum Pure { case A; }
echo json_encode([Suit::Hearts, Num::One, 'k' => Suit::Spades]), "\n";
var_dump(json_encode(Pure::A), json_last_error(), json_last_error_msg());
var_dump(json_encode([1, Pure::A], JSON_PARTIAL_OUTPUT_ON_ERROR));

// references
$x = 1;
$arr = [&$x, &$x];
echo json_encode($arr), "\n";

// closures and other objects
echo json_encode(function () {}), "\n";

// property hooks: virtual props without get are skipped, get hooks are called
class Hooked {
    public int $backed = 1 { set => $value * 2; }
    public $virt { get => "virtual:" . $this->backed; }
    private $hidden { get => "no"; }
    public readonly int $ro;
    function __construct() { $this->ro = 7; }
}
$h = new Hooked;
$h->backed = 5;
echo json_encode($h), "\n";

// inheritance: parent private props are not exposed, order is declaration order
class Base { public $b1 = 'b1'; private $bp = 'bp'; protected $bq = 'bq'; }
class Child extends Base { public $c1 = 'c1'; public $b1 = 'override'; }
echo json_encode(new Child), "\n";
echo json_encode([new Child], JSON_PRETTY_PRINT), "\n";
"#,
        r#"null null
true true
false false
0 0
-1 -1
9223372036854775807 9223372036854775807
-9223372036854775808 -9223372036854775808
1 1.0
0.1 0.1
-0 -0.0
1.0e+25 1.0e+25
1.5e-10 1.5e-10
123456789012345.67 123456789012345.67
0.30000000000000004 0.30000000000000004
3.1416
"a\/b\"c\\d\b\f\n\r\t\u0001\u001f<tag>&'amp' \u00e9 \u20ac\ud83d\ude00 \u2028\u2029"
"a/b\"c\\d\b\f\n\r\t\u0001\u001f<tag>&'amp' é €😀 \u2028\u2029"
"a\/b\"c\\d\b\f\n\r\t\u0001\u001f<tag>&'amp' é €😀   "
"a\/b\u0022c\\d\b\f\n\r\t\u0001\u001f\u003Ctag\u003E\u0026\u0027amp\u0027 \u00e9 \u20ac\ud83d\ude00 \u2028\u2029"
"""0"
[1,1.5,-3,12,12,1000,"0x1A","abc","1e999",1.0e+20,""]
{"12":34}
[]{}[1,2,3]{"1":1,"2":2}
{"0":1,"2":3}[1,3]
{"a":1,"b":[1,2],"c":[],"d":{},"5":null}
{
    "a": 1,
    "b": [
        1,
        [
            2,
            []
        ],
        {}
    ],
    "c": {
        "x": {
            "y": "z"
        }
    }
}
[
    []
]
{}
{"a":1,"nullable":null,"arr":{"k":"v"}}
{"a":1,"nullable":null,"arr":{"k":"v"}}

Deprecated: Creation of dynamic property P::$dyn is deprecated in /case.php on line 47

Deprecated: Creation of dynamic property P::$0 is deprecated in /case.php on line 48

Deprecated: Creation of dynamic property P::$ is deprecated in /case.php on line 49
{"a":1,"nullable":null,"arr":{"k":"v"},"dyn":"dynamic","0":"zero","":"empty"}
{"nullable":null,"arr":{"k":"v"},"dyn":"dynamic","0":"zero","":"empty"}
{"x":1,"y":{}}
{"0":1,"1":2}
[1,"s",[1,2],{"n":true},null]
{"pub":"p"}
{"0":"H","1":1,"k":"S"}
bool(false)
int(11)
string(46) "Non-backed enums have no default serialization"
string(5) "[1,0]"
[1,1]
{}
{"backed":10,"virt":"virtual:10","ro":7}
{"b1":"override","c1":"c1"}
[
    {
        "b1": "override",
        "c1": "c1"
    }
]
"#.as_bytes(),
        0,
    );
}

#[test]
fn encode_array_reentry() {
    super::assert_php(
        r#"<?php
class JsonArrayEditor implements JsonSerializable {
    public function __construct(public array &$source) {}
    public function jsonSerialize(): mixed {
        $this->source['replace'] = 'new';
        unset($this->source['remove']);
        $this->source['append'] = 'added';
        return 'callback';
    }
}
$source = ['call' => null, 'replace' => 'original', 'remove' => 'present'];
$source['call'] = new JsonArrayEditor($source);
var_dump(json_encode($source), $source['replace'], isset($source['remove']), $source['append']);

$shared = 'old';
$source = ['call' => new class($shared) implements JsonSerializable {
    public function __construct(public string &$value) {}
    public function jsonSerialize(): mixed {
        $this->value = 'new';
        return 'callback';
    }
}, 'ref' => &$shared];
var_dump(json_encode($source), $shared);
"#,
        r#"string(59) "{"call":"callback","replace":"original","remove":"present"}"
string(3) "new"
bool(false)
string(5) "added"
string(31) "{"call":"callback","ref":"new"}"
string(3) "new"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn encode_errors() {
    super::assert_php(
        r#"<?php
enum Pure { case Case; }
function show($label, $v) {
    echo $label, ": ";
    var_dump($v);
    echo "  -> ", json_last_error(), " ", json_last_error_msg(), "\n";
}

// INF / NAN
show("inf", json_encode(INF));
show("nan partial", json_encode([1, NAN, 2], JSON_PARTIAL_OUTPUT_ON_ERROR));
show("inf then utf8", json_encode([INF, "\xff"]));

// invalid UTF-8
$bad = "a\xffb\xe2\x82c\xf0\x9f\x98";
show("utf8", json_encode($bad));
show("utf8 partial", json_encode(["x" => $bad, "y" => 1], JSON_PARTIAL_OUTPUT_ON_ERROR));
show("utf8 ignore", json_encode($bad, JSON_INVALID_UTF8_IGNORE));
show("utf8 substitute", json_encode($bad, JSON_INVALID_UTF8_SUBSTITUTE));
show("utf8 substitute unescaped", json_encode($bad, JSON_INVALID_UTF8_SUBSTITUTE | JSON_UNESCAPED_UNICODE));
show("overlong", json_encode("\xc0\xaf \xed\xa0\x80 \xf4\x90\x80\x80"));
show("bad key partial", json_encode(["k\xff" => 1], JSON_PARTIAL_OUTPUT_ON_ERROR));

// recursion
$a = [1];
$a[] = &$a;
show("array recursion", json_encode($a));
show("array recursion partial", json_encode($a, JSON_PARTIAL_OUTPUT_ON_ERROR));
$o = new stdClass;
$o->self = $o;
$o->x = 1;
show("object recursion", json_encode($o));
show("object recursion partial", json_encode($o, JSON_PARTIAL_OUTPUT_ON_ERROR));
$shared = [1, 2];
show("shared not recursive", json_encode([$shared, $shared, 'o' => [$o->x, $o->x]]));

class Rec implements JsonSerializable {
    public $child;
    function jsonSerialize(): mixed { return ['child' => $this->child]; }
}
$r = new Rec;
$r->child = $r;
show("serializable recursion", json_encode($r));
show("serializable recursion partial", json_encode($r, JSON_PARTIAL_OUTPUT_ON_ERROR));

// depth
$deep = [[[1]]];
foreach ([0, 1, 2, 3, 4] as $d) {
    show("depth $d", json_encode($deep, 0, $d));
}
show("depth partial", json_encode($deep, JSON_PARTIAL_OUTPUT_ON_ERROR, 1));
show("depth obj", json_encode((object)['a' => (object)['b' => 1]], 0, 1));
show("scalar depth 0", json_encode(1, 0, 0));

// throw on error
foreach ([INF, "\xff", $a, Pure::Case] as $v) {
    json_encode("ok");
    try {
        json_encode($v, JSON_THROW_ON_ERROR);
    } catch (JsonException $e) {
        echo get_class($e), "(", $e->getCode(), "): ", $e->getMessage(), " / last=", json_last_error(), "\n";
    }
}
json_encode(INF);
var_dump(json_encode([1], JSON_THROW_ON_ERROR), json_last_error());
// THROW + PARTIAL: partial wins, error is recorded
var_dump(json_encode([INF], JSON_THROW_ON_ERROR | JSON_PARTIAL_OUTPUT_ON_ERROR), json_last_error());


// exceptions from jsonSerialize
class Boom implements JsonSerializable {
    function jsonSerialize(): mixed { throw new RuntimeException("boom"); }
}
try {
    json_encode([1, new Boom]);
} catch (RuntimeException $e) {
    echo "caught ", $e->getMessage(), "\n";
}
echo json_last_error(), "\n";

// jsonSerialize returning invalid data propagates the inner error
class Inner implements JsonSerializable {
    function jsonSerialize(): mixed { return ["v" => NAN]; }
}
show("inner nan", json_encode(["i" => new Inner]));
show("inner nan partial", json_encode(["i" => new Inner], JSON_PARTIAL_OUTPUT_ON_ERROR));

// nested json_encode inside jsonSerialize keeps its own error state
class Nested implements JsonSerializable {
    function jsonSerialize(): mixed { return json_encode([1, 2]); }
}
show("nested", json_encode(new Nested));

// pretty print with partial errors
show("pretty partial", json_encode(["a" => "\xff", "b" => [NAN]], JSON_PRETTY_PRINT | JSON_PARTIAL_OUTPUT_ON_ERROR));
"#,
        r#"inf: bool(false)
  -> 7 Inf and NaN cannot be JSON encoded
nan partial: string(7) "[1,0,2]"
  -> 7 Inf and NaN cannot be JSON encoded
inf then utf8: bool(false)
  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded
utf8: bool(false)
  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded
utf8 partial: string(16) "{"x":null,"y":1}"
  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded
utf8 ignore: string(5) ""abc""
  -> 0 No error
utf8 substitute: string(23) ""a\ufffdb\ufffdc\ufffd""
  -> 0 No error
utf8 substitute unescaped: string(14) ""a�b�c�""
  -> 0 No error
overlong: bool(false)
  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded
bad key partial: string(6) "{"":1}"
  -> 5 Malformed UTF-8 characters, possibly incorrectly encoded
array recursion: bool(false)
  -> 6 Recursion detected
array recursion partial: string(8) "[1,null]"
  -> 6 Recursion detected
object recursion: bool(false)
  -> 6 Recursion detected
object recursion partial: string(19) "{"self":null,"x":1}"
  -> 6 Recursion detected
shared not recursive: string(31) "{"0":[1,2],"1":[1,2],"o":[1,1]}"
  -> 0 No error
serializable recursion: bool(false)
  -> 6 Recursion detected
serializable recursion partial: string(14) "{"child":null}"
  -> 6 Recursion detected
depth 0: bool(false)
  -> 1 Maximum stack depth exceeded
depth 1: bool(false)
  -> 1 Maximum stack depth exceeded
depth 2: bool(false)
  -> 1 Maximum stack depth exceeded
depth 3: string(7) "[[[1]]]"
  -> 0 No error
depth 4: string(7) "[[[1]]]"
  -> 0 No error
depth partial: string(7) "[[[1]]]"
  -> 1 Maximum stack depth exceeded
depth obj: bool(false)
  -> 1 Maximum stack depth exceeded
scalar depth 0: string(1) "1"
  -> 0 No error
JsonException(7): Inf and NaN cannot be JSON encoded / last=0
JsonException(5): Malformed UTF-8 characters, possibly incorrectly encoded / last=0
JsonException(6): Recursion detected / last=0
JsonException(11): Non-backed enums have no default serialization / last=0
string(3) "[1]"
int(7)
string(3) "[0]"
int(7)
caught boom
0
inner nan: bool(false)
  -> 7 Inf and NaN cannot be JSON encoded
inner nan partial: string(13) "{"i":{"v":0}}"
  -> 7 Inf and NaN cannot be JSON encoded
nested: string(7) ""[1,2]""
  -> 0 No error
pretty partial: string(45) "{
    "a": null,
    "b": [
        0
    ]
}"
  -> 7 Inf and NaN cannot be JSON encoded
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn encode_validation() {
    super::assert_php(
        r#"<?php

class ObservedJsonValue implements JsonSerializable {
    public int $calls = 0;

    public function jsonSerialize(): mixed {
        return ++$this->calls;
    }
}

$value = new ObservedJsonValue;
foreach ([2147483648, -2147483649] as $depth) {
    try {
        json_encode($value, depth: $depth);
    } catch (ValueError $exception) {
        echo $exception->getMessage(), "\n";
    }
}
var_dump(json_encode(7, depth: -2147483648), json_encode([7], depth: 2147483647));

$payload = ["prefix\xff" => $value, 'after' => $value];
var_dump(json_encode($payload), $value->calls, json_last_error());
try {
    json_encode((object) $payload, JSON_THROW_ON_ERROR);
} catch (JsonException $exception) {
    var_dump($exception->getCode(), $value->calls);
}
var_dump(json_encode($payload, JSON_PARTIAL_OUTPUT_ON_ERROR), $value->calls, json_last_error());
var_dump(json_encode($payload, JSON_INVALID_UTF8_SUBSTITUTE), $value->calls, json_last_error());
"#,
        r#"json_encode(): Argument #3 ($depth) must be between -2147483648 and 2147483647
json_encode(): Argument #3 ($depth) must be between -2147483648 and 2147483647
string(1) "7"
string(3) "[7]"
bool(false)
int(0)
int(5)
int(5)
int(0)
string(16) "{"":1,"after":2}"
int(2)
int(5)
string(28) "{"prefix\ufffd":3,"after":4}"
int(4)
int(0)
"#
        .as_bytes(),
        0,
    );
}
