<?php
// requires: dom simplexml

foreach ([
    'UTF-8' => ["\xef\xbb\xbf", "é😀"],
    'UTF-16LE' => ["\xff\xfe", "\xe9\x00\x3d\xd8\x00\xde"],
    'UTF-16BE' => ["\xfe\xff", "\x00\xe9\xd8\x3d\xde\x00"],
] as $encoding => [$bom, $body]) {
    foreach ([false, true] as $declared) {
        $prefix = $declared ? "<?xml version='1.0' encoding='$encoding'?>\n" : '';
        $prefix .= "<root>\n";
        $suffix = '</root>';
        if ($encoding !== 'UTF-8') {
            $format = $encoding === 'UTF-16LE' ? 'v*' : 'n*';
            $prefix = pack($format, ...array_values(unpack('C*', $prefix)));
            $suffix = pack($format, ...array_values(unpack('C*', $suffix)));
        }
        $xml = $bom . $prefix . $body . $suffix;
        $path = tempnam(sys_get_temp_dir(), 'php-rs-xml-bom-');
        try {
            file_put_contents($path, $xml);
            $legacy = new DOMDocument;
            $legacy->loadXML($xml);
            $modern = Dom\XMLDocument::createFromFile($path);
            $overridden = Dom\XMLDocument::createFromString($xml, overrideEncoding: $encoding);
            var_dump($legacy->encoding, $legacy->documentElement->getLineNo());
            foreach ([$modern, $overridden] as $document) {
                var_dump($document->charset, bin2hex($document->saveXml()));
            }
            var_dump((string) simplexml_load_string($xml), (string) simplexml_load_file($path));
        } finally {
            unlink($path);
        }
    }
}
