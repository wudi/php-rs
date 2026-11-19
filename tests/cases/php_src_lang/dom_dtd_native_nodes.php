<?php
// requires: dom

// Standalone DTDs have no hidden document. Releasing them uses the DTD
// destructor rather than walking shared declaration tables as ordinary nodes.
foreach ([new DOMImplementation(), new Dom\Implementation()] as $implementation) {
    for ($i = 0; $i < 3; $i++) {
        $dtd = $implementation->createDocumentType('root', 'public', 'system');
        var_dump(get_class($dtd), $dtd->nodeType, $dtd->nodeName);
        var_dump($dtd->name, $dtd->publicId, $dtd->systemId);
        var_dump($dtd->ownerDocument, $dtd->parentNode, $dtd->baseURI);
        $entities = $dtd->entities;
        $notations = $dtd->notations;
        $children = $dtd->childNodes;
        unset($dtd);
        // Maps/lists must retain the wrapper which owns their native DTD.
        var_dump($entities->length, $notations->length, $children->length);
        unset($entities, $notations, $children);
    }
}

// A DTD's namespace/content/attribute offsets contain declaration tables,
// not the corresponding xmlNode fields. Exercise nonempty tables and retain
// declaration wrappers beyond the document wrapper's lifetime.
$xml = '<!DOCTYPE root [<!ELEMENT root EMPTY><!ENTITY e "value">'
    . '<!NOTATION n SYSTEM "notation">]><root/>';
foreach ([false, true] as $modern) {
    $implementation = $modern ? new Dom\Implementation() : new DOMImplementation();
    if ($modern) {
        $document = Dom\XMLDocument::createFromString($xml);
    } else {
        $document = new DOMDocument();
        $document->loadXML($xml);
    }
    $dtd = $document->doctype;
    if (!$modern) {
        var_dump($dtd->namespaceURI, $dtd->prefix, $dtd->localName);
    }
    foreach (['root', 'other'] as $name) {
        $other = $implementation->createDocumentType($name, '', '');
        var_dump($dtd->isEqualNode($other));
        unset($other);
    }
    $entity = $dtd->entities->getNamedItem('e');
    $notation = $modern ? null : $dtd->notations->getNamedItem('n');
    unset($document, $dtd);
    var_dump($entity->nodeName, $entity->textContent);
    if ($notation !== null) {
        var_dump($notation->nodeName, $notation->systemId);
    }
    unset($entity, $notation);
}

// GH-25268: declarations cannot be cloned into ordinary native nodes.
$document = Dom\XMLDocument::createFromString($xml);
foreach ([$document->doctype->entities->getNamedItem('e'), $document->doctype->childNodes[0]] as $declaration) {
    $copy = clone $declaration;
    try {
        var_dump($copy->nodeName);
    } catch (DOMException $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
    try {
        var_dump($declaration->cloneNode());
    } catch (DOMException $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
}
