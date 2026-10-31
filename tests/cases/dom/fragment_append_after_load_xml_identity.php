<?php
// A node wrapper is looked up from the node, and libxml2 reuses a freed node's
// address at once. `loadXML()` frees the document node the constructor left
// behind: whenever `createTextNode()` then landed on that address it was
// handed the previous document's wrapper (~17% of runs), so `append()` named a
// DOMDocument and threw Hierarchy Request Error. The rounds below repeat the
// constructor/load/replace cycle so a stale entry is very likely to show.
for ($round = 0; $round < 200; $round++) {
	$document = new DOMDocument();
	$document->loadXML('<root/>');
	$docid = spl_object_id($document);
	$sut = $document->createDocumentFragment();
	for ($i = 0; $i < 10; $i++) {
		$textNode = $document->createTextNode("Node$i");
		if (spl_object_id($textNode) === $docid) {
			echo "BUG: createTextNode returned the document\n";
		}
		$sut->append($textNode);
	}
	$document->documentElement->append($sut);
}
echo "ok\n";
