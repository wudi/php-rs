<?php
class Ledger {
    private static bool $quiet = true;
    public int $entry {
        set {
            if (!self::$quiet) {
                echo "checked $value\n";
                if ($value < 0) throw new RangeException;
                $value++;
            }
            $this->entry = $value;
        }
    }
    public mixed $note;
    public static function quiet(bool $on): void { self::$quiet = $on; }
    public function record($value) {
        static $calls = 0;
        ++$calls;
        $this->entry = $value;
    }
    public function annotate($value): static {
        $this->note = $value;
        return $this;
    }
}
class CustomLedger extends Ledger {
    public function annotate($value): static {
        $this->note = "custom $value";
        return $this;
    }
}
class PriorNote {
    public function __destruct() { echo "released\n"; }
}
function annotate($ledger, $value) { return $ledger->annotate($value); }
$l = new Ledger;
for ($i = 0; $i < 180; $i++) {
    $l->record($i);
    $same = annotate($l, $i);
}
var_dump($same === $l, $l->entry, $same->note);
Ledger::quiet(false);
foreach (['42', -1, []] as $input) {
    try { $l->record($input); }
    catch (Throwable $e) { echo $e::class, "\n"; }
    var_dump($l->entry);
}
Ledger::quiet(true);
$l->record(9);
$l->note = new PriorNote;
annotate($l, 'next');
$alias =& $l->note;
annotate($l, 'shared');
var_dump($l->entry, $alias, annotate(new CustomLedger, 'other')->note);
