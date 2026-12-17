<?php
class TypedAppendRegression {
    public int $value;
    public function append(): void { $this->value[] = 1; }
}
$box = new TypedAppendRegression;
try { $box->append(); echo "no-throw\n"; }
catch (TypeError $e) { echo "type\n"; }
catch (Error $e) { echo "error\n"; }
var_dump(isset($box->value));

class TypedAppendProbeTemp {
    public function __construct(private array &$events) { $events[] = "construct"; }
    public function value(): int { $this->events[] = "rhs"; return 2; }
    public function __destruct() { $this->events[] = "destruct"; }
}

$events = [];
$probe = new TypedAppendRegression;
try {
    $probe->value[] = (new TypedAppendProbeTemp($events))->value();
    $events[] = "assigned";
} catch (Error $e) {
    echo $e::class, " ", $e->getMessage(), " ", $e->getFile(), ":", $e->getLine(), "\n";
    $events[] = "catch:" . $e::class;
} finally {
    $events[] = "finally";
}
var_dump($events);
var_dump(get_object_vars($probe));
$rp = new ReflectionProperty($probe, 'value');
var_dump($rp->isInitialized($probe));
var_dump(isset($probe->value));
?>
