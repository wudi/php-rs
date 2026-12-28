<?php
interface Linked {}
interface NamedLink extends Linked {}
class LinkBase implements NamedLink {
    public int $id = 1;
    public string $name = 'base';
    public array $items = [];
    public ?object $next = null;
    public int $local = 10;
}
class Link extends LinkBase {}

function makeLink(Link $owner): Link {
    $copy = clone $owner;
    $copy->local++;
    $copy->id++;
    $copy->items[] = $owner;
    $copy->next = $owner;
    return $copy;
}

function sweepLinks(): void {
    $before = gc_status();
    $collected = gc_collect_cycles();
    $after = gc_status();
    var_dump($collected, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
}

gc_collect_cycles();
$node = new Link;
$alias =& $node->id;
$local =& $node->local;
unset($local);
$node->next = makeLink($node);
$copy = $node->next;
var_dump(is_subclass_of($copy, 'liNKbaSE'), $copy instanceof Linked,
    $copy instanceof Iterator, $node->items, $node->local, $copy->local, $alias);
$watch = WeakReference::create($copy);
unset($node->id, $copy);
sweepLinks();
var_dump($watch->get()->items[0] === $node);
try {
    $alias = [];
} catch (TypeError $e) {
    echo "clone keeps type\n";
}
unset($node);
sweepLinks();
var_dump($watch->get());
$alias = [];
var_dump($alias);

// A weak reference can itself be a map key. Losing its referent must
// leave the key and its value alive until the last key owner goes away.
$map = new WeakMap;
$target = new Link;
$key = WeakReference::create($target);
$node = new Link;
$node->next = makeLink($node);
$map[$key] = [$node->next, $node];
$watch = WeakReference::create($node);
unset($node, $target);
sweepLinks();
var_dump($key->get(), $map[$key][0]->next === $watch->get());
unset($key);
sweepLinks();
var_dump(count($map), $watch->get());

class Witness {
    function __construct(public string $label) {}
    function __destruct() { echo "release $this->label\n"; }
}

// Nested releases can queue destructors after a prefix of shared slots.
$owner = new Link;
$owner->items = [new Witness('array')];
$clone = clone $owner;
$owner->next = new Witness('original');
$clone->next = new Witness('clone');
unset($owner, $clone);

// The map value points back to its weak key. A live referent does not
// keep that key alive, and its replacement must get a fresh registration.
$target = new Link;
$key = WeakReference::create($target);
$weakKey = WeakReference::create($key);
$map[$key] = [$key, new Witness('map')];
unset($key);
sweepLinks();
var_dump(count($map), $weakKey->get(), WeakReference::create($target)->get() === $target);
