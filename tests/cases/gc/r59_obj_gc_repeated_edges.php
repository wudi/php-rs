<?php
class Branch {
    public int $missing;
    public $left, $right, $back;
    public string $prefix = '';
    public bool $active = true;
    public int $depth = 2;
    public float $scale = -0.0;
    public string $separator = '/';
}

function walkBranches(bool $mixed, bool $keep) {
    $top = new Branch;
    $top->left = new Branch;
    $top->right = $top->left;
    $top->left->left = new Branch;
    $top->left->right = $top->left->left;
    $top->left->left->back = $top;
    if ($mixed) {
        $top->left->left->right = [$top->left, $top];
    }
    $top->separator[0] = ':';
    $top->left->prefix .= 'child';
    $id = [
        spl_object_id($top) => 'root',
        spl_object_id($top->left) => 'child',
        spl_object_id($top->left->left) => 'leaf',
    ];
    $watch = WeakReference::create($top->left);
    $live = $keep ? $top->left->left : null;
    // Clear the existing roots. A single new root must lead to all
    // descendants, counting each incoming property even on a repeat.
    gc_collect_cycles();
    unset($top);
    $before = gc_status();
    $first = gc_collect_cycles();
    $after = gc_status();
    var_dump($before['roots'], $first, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $watch->get() !== null);
    if ($keep) {
        var_dump($live->back->separator, $live->separator, $live->back->left->prefix,
            isset($live->missing), $live->scale);
        unset($live);
        var_dump(gc_collect_cycles(), $watch->get());
    }
    $a = new Branch;
    $b = new Branch;
    $c = new Branch;
    var_dump($id[spl_object_id($a)], $id[spl_object_id($b)], $id[spl_object_id($c)]);
}

// Keep loop temporaries out of the root counts.
walkBranches(false, false);
walkBranches(true, false);
walkBranches(false, true);
walkBranches(true, true);
