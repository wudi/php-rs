<?php
$implementation = Dom\HTMLDocument::createEmpty()->implementation;
foreach ([null, '', "é & <title>\r\n", '</title><p>literal</p>', "a\0b"] as $title) {
    try {
        $doc = $implementation->createHTMLDocument($title);
        var_dump($doc->saveHTML(), $doc->head->namespaceURI, $doc->charset);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
