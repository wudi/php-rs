<?php
// requires: dom simplexml zlib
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
    file_put_contents('main.gz', gzencode('<root>') . gzencode('été</root>'));
    foreach (['compress.zlib://main.gz', 'compress.zlib://' . realpath('main.gz')] as $uri) {
        $stream = fopen('php://memory', 'rb');
        var_dump($legacy->load($uri), $legacy->documentURI === $uri, $legacy->textContent);
        $next = fopen('php://memory', 'rb');
        var_dump((int) $next - (int) $stream);
        fclose($next);
        fclose($stream);
        $modern = Dom\XMLDocument::createFromFile($uri);
        var_dump($modern->documentURI === $uri, $modern->documentElement->textContent);
        foreach ([simplexml_load_file($uri), new SimpleXMLElement($uri, 0, true)] as $sx) {
            var_dump(dom_import_simplexml($sx)->ownerDocument->documentURI === $uri, (string) $sx);
        }
    }
    $modern = Dom\XMLDocument::createFromFile('compress.zlib://link.xml');
    var_dump($modern->documentURI, $modern->documentElement->firstElementChild->namespaceURI);
} finally {
    unlink('main.gz');
    unlink('link.xml');
    unlink('main file.xml');
    chdir($cwd);
    rmdir($dir);
}

$data = '<root xmlns:p="urn:test"><p:child>é</p:child></root>';
foreach ([
    'data://text/xml,' . rawurlencode($data),
    'data://text/xml;base64,' . base64_encode($data),
] as $uri) {
    $legacy = new DOMDocument();
    var_dump($legacy->load($uri), $legacy->documentURI === $uri);
    $modern = Dom\XMLDocument::createFromFile($uri);
    var_dump($modern->documentURI === $uri, $modern->documentElement->firstElementChild->namespaceURI);
    $previous = fopen('php://memory', 'rb');
    $sx = simplexml_load_file($uri);
    $next = fopen('php://memory', 'rb');
    var_dump((int) $next - (int) $previous);
    foreach ([$sx, new SimpleXMLElement($uri, 0, true)] as $element) {
        var_dump(dom_import_simplexml($element)->ownerDocument->documentURI === $uri);
        var_dump((string) $element->children('p', true)->child);
    }
    fclose($next);
    fclose($previous);
}
