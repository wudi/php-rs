<?php
class Link {
    public $parent, $first, $last, $next, $prev, $other;
    public int $level;
    public bool $active = true;
    public float $weight = 1.5;
    public int $visits = 0;
}

function collectLinks(): void {
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    echo "roots ", $before['roots'], " -> ", $after['roots'],
        ", runs ", $after['runs'] - $before['runs'],
        ", collected ", $count, "/", $after['collected'] - $before['collected'], "\n";
}

function exerciseLinks(bool $mixed): void {
    $root = new Link;
    $left = $root->first = new Link;
    $right = $root->last = new Link;
    $left->parent = $right->parent = $root;
    $left->next = $right;
    $right->prev = $left;
    $leaf = $left->first = $left->last = new Link;
    $leaf->parent = $left;
    $leaf->other = $mixed ? [$root, $root, $leaf] : $leaf;
    $root->other = $left;
    $watch = WeakReference::create($leaf);
    $ids = [spl_object_id($root) => 'root', spl_object_id($left) => 'left',
        spl_object_id($right) => 'right', spl_object_id($leaf) => 'leaf'];

    // Leave only one buffered root for the tree and keep a child externally.
    unset($left, $leaf);
    gc_collect_cycles();
    $dead = new Link;
    $dead->next = $dead;
    $dead->other = $right;
    unset($root, $dead);
    collectLinks();
    var_dump($watch->get() === $right->prev->first, $right->parent->last === $right);
    // Clear temporary reads so only the final external release seeds the walk.
    var_dump(gc_collect_cycles());
    unset($right);
    collectLinks();
    var_dump($watch->get());
    $reused = [];
    for ($i = 0; $i < 4; ++$i) {
        $reused[] = $node = new Link;
        echo $ids[spl_object_id($node)], "\n";
    }
}
exerciseLinks(false);
exerciseLinks(true);

class FinalLink extends Link {
    public function __destruct() {
        echo "drop ", $this->level, " nested ", gc_collect_cycles(), "\n";
    }
}
$a = new FinalLink;
$b = new FinalLink;
$a->level = 1;
$b->level = 2;
$a->first = $a->last = $b;
$b->parent = $a;
unset($a, $b);
collectLinks();
collectLinks();

class BaseRecord {
    private $key = 'base';
    protected int $count = 4;
    public int $missing;
    public int $alias = 6;
}
#[AllowDynamicProperties]
class Record extends BaseRecord {
    private $key = 'child';
    public string $text = 'text';
    public array $items = [2];
    public $peer;
}

$r = new Record;
$r->peer = new Link;
$alias =& $r->alias;
$sole =& $r->text;
unset($sole);
$cast = (array) $r;
foreach ($cast as $name => $value) {
    echo bin2hex($name), "\n";
}
$cast['alias']++;
$cast['text'] .= '!';
$cast['items'][] = 5;
var_dump($alias, $r->text, $r->items, $cast['peer'] === $r->peer,
    $cast["\0BaseRecord\0key"], $cast["\0Record\0key"], $cast["\0*\0count"]);
try {
    $cast['alias'] = [];
} catch (TypeError $e) {
    echo "typed reference\n";
}
unset($r->text);
$r->missing = 9;
$r->extra = 'dynamic';
$r->{'12'} = 'numeric';
var_dump(array_map('bin2hex', array_keys((array) $r)), ((array) $r)[12]);
