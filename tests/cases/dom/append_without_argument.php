<?php
// `append()` with no argument still builds the temporary document fragment the
// spec's node list produces. That fragment never carries a wrapper, so the
// `node->_private == NULL` test in `php_dom_shim_free_temp_fragment` ("not a
// caller-provided node") must release it: without that, every zero-argument
// call leaks one fragment, which shows as RSS growth in a long loop.
function call($label, $f) {
    try { $f(); echo "$label ok\n"; }
    catch (Throwable $e) { echo "$label ", get_class($e), ": ", $e->getMessage(), "\n"; }
}
$doc = new DOMDocument();
$doc->loadXML('<r><a/><b/></r>');
$root = $doc->documentElement;

call('element append()', function () use ($root) { $root->append(); });
call('element prepend()', function () use ($root) { $root->prepend(); });
echo 'after element ops: ', $root->childNodes->length, "\n";

// a fragment held by a PHP variable: the wrapper exists, the call adds nothing
$frag = $doc->createDocumentFragment();
call('fragment append()', function () use ($frag) { $frag->append(); });
call('fragment prepend()', function () use ($frag) { $frag->prepend(); });
echo 'held fragment children: ', $frag->childNodes->length, "\n";

// a fragment with no wrapper of its own
call('unheld fragment append()', function () use ($doc) {
    $doc->createDocumentFragment()->append();
});

// a child-node method with no argument must not touch the tree either
call('child after()', function () use ($root) {
    $b = $root->lastChild;
    $b->after();
    $b->before();
    $b->replaceWith();
});
echo $root->childNodes->length, ' ', $root->textContent, "\n";

// the empty temporary must leave the tree alone
$root->append();
$root->prepend();
$root->replaceChildren();
echo $doc->saveXML();
echo 'final children: ', $root->childNodes->length, "\n";
