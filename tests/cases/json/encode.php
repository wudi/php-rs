<?php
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

// The first escape may occur after a long plain prefix in a key or value.
foreach ([JSON_HEX_TAG, JSON_HEX_AMP, JSON_HEX_APOS, JSON_HEX_QUOT] as $flag) {
    $prefix = str_repeat("a", 228);
    $text = $prefix . "<&'\"/>é";
    echo json_encode([$text => $text], $flag | JSON_UNESCAPED_SLASHES), "\n";
    var_dump(json_encode($prefix . "\xff", $flag), json_last_error());
}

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
