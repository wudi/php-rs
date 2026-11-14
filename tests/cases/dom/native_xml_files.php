<?php
// requires: dom simplexml
$dir = tempnam(sys_get_temp_dir(), 'native-xml');
unlink($dir);
mkdir($dir);
$cwd = getcwd();
try {
    chdir($dir);
    file_put_contents('main file.xml', "<root xmlns:p=\"urn:test\">\n<p:child>é</p:child>\n</root>");
    symlink('main file.xml', 'link.xml');
    $path = realpath('main file.xml');
    $canonical = str_replace(' ', '%20', $path);
    $legacy = new DOMDocument();
    var_dump($legacy->load('link.xml'), $legacy->documentURI === $canonical, $legacy->saveXML());
    $modern = Dom\XMLDocument::createFromFile('link.xml');
    var_dump($modern->documentURI === 'file://'.$canonical, $modern->saveXML());
    var_dump($modern->documentElement->firstElementChild->getLineNo());
    foreach ([simplexml_load_file('./link.xml'), new SimpleXMLElement('./link.xml', 0, true)] as $sx) {
        $root = dom_import_simplexml($sx);
        var_dump($root->ownerDocument->documentURI, (string) $sx->children('p', true)->child);
    }
    foreach (['file://' . $canonical, 'file://localhost' . $canonical, 'file://' . $path] as $uri) {
        var_dump($legacy->load($uri), $legacy->documentURI === $canonical);
        $modern = Dom\XMLDocument::createFromFile($uri);
        var_dump($modern->documentURI === 'file://' . $canonical);
        foreach ([simplexml_load_file($uri), new SimpleXMLElement($uri, 0, true)] as $sx) {
            $root = dom_import_simplexml($sx);
            var_dump($root->ownerDocument->documentURI === str_replace(' ', '%20', $uri));
            var_dump((string) $sx->children('p', true)->child);
        }
    }
} finally {
    unlink('link.xml');
    unlink('main file.xml');
    chdir($cwd);
    rmdir($dir);
}
