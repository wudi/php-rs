<?php
// A node wrapper owns the document it was reached through. `loadXML()` (and
// load/loadFile/loadHTML/loadHTMLFile) replaces the document node the wrapper
// points at, and the wrapper keeps answering for that node, so the object
// cache must stop returning it: the node now belongs to the *old* tree, which
// `$root` keeps alive through its own document reference.
$d = new DOMDocument();
$d->loadXML('<old><a/></old>');
$root = $d->documentElement;
$before = $root->ownerDocument;
var_dump($before === $d);
$d->loadXML('<new/>');
$after = $root->ownerDocument;
var_dump($after === $d);
var_dump($after === $before);
var_dump($after->documentElement === $root);
var_dump($after->documentElement->nodeName);
echo $after->saveXML();
echo $d->saveXML();
