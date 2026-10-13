<?php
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
