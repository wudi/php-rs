<?php
// The tree a load replaces is not leaked. A wrapper taken before loadXML()
// keeps the old tree alive, and when that wrapper goes the old tree is freed
// with its DocRef. Pinned from both sides: the old tree is still reachable
// through the wrapper, and the per-replace cost is a constant, so usage does
// not climb with the number of replaces (a leaked tree would add ~a document
// per round, and the two figures below would separate).
$big = '<r>' . str_repeat('<a>0123456789</a>', 5000) . '</r>';

function replaces($n, $big) {
    $doc = new DOMDocument();
    $doc->loadXML('<start/>');
    $root = $doc->documentElement;       // wrapper on the tree being replaced
    $doc->loadXML('<new/>');
    $first = $root->ownerDocument;       // the old document, kept alive here
    $same = $first->documentElement === $root;
    for ($i = 0; $i < $n; $i++) {
        $doc->loadXML($big);
        $doc->loadXML('<new/>');
    }
    gc_collect_cycles();
    $used = memory_get_usage();
    unset($first, $root);
    gc_collect_cycles();
    return [$same, $used - memory_get_usage()];
}

[$same, $released] = replaces(10, $big);
echo 'old tree reachable: ', var_export($same, true), "\n";
echo 'old tree released when the wrapper goes: ', var_export($released > 0, true), "\n";
$small = replaces(10, $big)[1];
$large = replaces(200, $big)[1];
echo 'bounded across replaces: ', var_export($large < $small + 20000, true), "\n";
