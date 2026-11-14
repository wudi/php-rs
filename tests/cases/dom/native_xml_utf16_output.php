<?php
// requires: dom

foreach (['UTF-16', 'utf-16'] as $encoding) {
    $doc = Dom\XMLDocument::createEmpty(encoding: $encoding);
    $root = $doc->appendChild($doc->createElement('root'));
    $root->setAttribute('name', 'é');
    $root->appendChild($doc->createElement('empty'));
    $text = $root->appendChild($doc->createTextNode('😀'));
    foreach ([null, $doc, $root, $text, $root->getAttributeNode('name')] as $node) {
        foreach ([0, LIBXML_NOXMLDECL, LIBXML_NOEMPTYTAG] as $flags) {
            echo bin2hex($doc->saveXml($node, $flags)), "\n";
        }
    }

    $path = tempnam(sys_get_temp_dir(), 'php-rs-utf16-output-');
    try {
        foreach ([0, LIBXML_NOXMLDECL, LIBXML_NOEMPTYTAG] as $flags) {
            var_dump($doc->saveXmlFile($path, $flags));
            echo bin2hex(file_get_contents($path)), "\n";
        }
    } finally {
        unlink($path);
    }
}
