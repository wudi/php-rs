<?php
// requires: dom simplexml

foreach ([
    'Windows-1251' => "\xc6\xe0",
    'windows-1252' => "\x80\xa3",
    'ISO-8859-1' => "\x80\xe9",
    'US-ASCII' => 'ab',
    'UTF-8' => "\xc3\xa9",
] as $encoding => $body) {
    $xml = "<?xml version='1.0' encoding='$encoding'?>\r\n<r a='$body'>\n$body</r>";
    $path = tempnam(sys_get_temp_dir(), 'php-rs-xml-encoding-');
    file_put_contents($path, $xml);
    $legacy = new DOMDocument;
    $legacy->loadXML($xml);
    $legacyFile = new DOMDocument;
    $legacyFile->load($path);
    $modern = Dom\XMLDocument::createFromString($xml);
    $modernFile = Dom\XMLDocument::createFromFile($path);
    foreach ([$legacy, $legacyFile, $modern, $modernFile] as $doc) {
        $root = $doc->documentElement;
        var_dump(
            $doc instanceof DOMDocument ? $doc->encoding : $doc->charset,
            $root->getLineNo(),
            bin2hex($root->getAttribute('a')),
            bin2hex($root->textContent),
            bin2hex($doc->saveXML()),
        );
    }
    var_dump(bin2hex((string) simplexml_load_string($xml)), bin2hex((string) simplexml_load_file($path)));
    $override = Dom\XMLDocument::createFromString("<r>$body</r>", overrideEncoding: $encoding);
    var_dump($override->charset, bin2hex($override->documentElement->textContent));
    unlink($path);
}
