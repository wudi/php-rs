<?php
class P {
    public $a = "default";
    protected $b = "default";
    private $c = "default";
    public private(set) string $d = "default";
}
$p = new P();
var_dump(clone($p, ["a" => "A1"]));
try { clone($p, ["b" => "x"]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), PHP_EOL; }
try { clone($p, ["d" => "x"]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), PHP_EOL; }
