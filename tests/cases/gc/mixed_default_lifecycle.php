<?php
class ScalarRecord {
    public int $pending;
    public $optional;
    public int $depth = 0;
    public bool $enabled = false;
    public float $scale = 1.25;
    public string $label = '';
    public ?self $next = null;
}

enum State { case Fresh; case Used; }

class Record extends ScalarRecord {
    public string $title = 'original';
    public array $items = [];
    public array $nested = [['initial']];
    public State $state = State::Fresh;
}

class Links {
    public $first, $alias, $last;
}

class Witness {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

for ($i = 0; $i < 3; ++$i) {
    $record = new ScalarRecord;
    var_dump(isset($record->pending), (array) $record);
    $record->pending = 10;
    $record->label = 'changed';
    $record->enabled = true;
    unset($record);
}

$original = new Record;
$original->pending = 12;
$typed =& $original->pending;
$links = new Links;
$links->alias =& $typed;
$links->first = new Witness('first');
$links->last = new Witness('last');
$copy = clone $original;
$copy->items[] = 'copy';
$copy->nested[0][] = 'changed';
$copy->state = State::Used;
$copy->title .= ' copy';
++$copy->pending;
var_dump($original->pending, $copy->items, $copy->nested, $copy->state->name, $copy->title);
unset($original);
try {
    $links->alias = [];
} catch (TypeError $e) {
    echo "typed clone still live\n";
}
unset($copy);
$links->alias = ['released'];
var_dump($typed);
unset($links);
$fresh = new Record;
var_dump($fresh->items, $fresh->nested, $fresh->state === State::Fresh, $fresh->title);
unset($fresh);

gc_collect_cycles();
$map = new WeakMap;
$key = new Record;
$peer = clone $key;
$key->next = $peer;
$peer->items = [$key, $key];
$map[$key] = $peer;
$watch = WeakReference::create($key);
unset($key);
var_dump(gc_collect_cycles(), count($map), $map[$watch->get()] === $peer);
unset($peer);
$before = gc_status();
$count = gc_collect_cycles();
$after = gc_status();
var_dump($count, $after['collected'] - $before['collected'], $after['runs'] - $before['runs'],
    $watch->get(), count($map));

// A reference root between object roots must keep its own graph index.
class FinalRecord extends Record {
    public function __destruct() { echo "cycle $this->title\n"; }
}
$first = new FinalRecord;
$first->title = 'first';
$first->next = $first;
unset($first);
$ring = [];
$ring[] =& $ring;
unset($ring);
$last = new FinalRecord;
$last->title = 'last';
$last->next = $last;
$last->items[] = $last;
unset($last);
var_dump(gc_collect_cycles(), gc_collect_cycles());
