<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
$ascii = "<!ATTLIST root label CDATA '";
$utf16 = static function (string $text, bool $littleEndian): string {
    $out = $littleEndian ? "\xff\xfe" : "\xfe\xff";
    foreach (str_split($text) as $byte) {
        $out .= $littleEndian ? $byte . "\0" : "\0" . $byte;
    }
    return $out;
};

try {
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root/>';
    foreach ([
        "\xef\xbb\xbf" . $ascii . "café'>",
        "<?xml\tencoding='ISO-8859-1'?>" . $ascii . "caf\xe9'>",
        "<?xml version='1.0' encoding='Windows-1252'?>" . $ascii . "\x80'>",
        $utf16("<?xml version='1.0' encoding='UTF-16'?>" . $ascii . "&#233;'>", true),
        $utf16($ascii . "&#233;'>", false),
    ] as $dtd) {
        file_put_contents($file, $dtd);
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, LIBXML_DTDATTR);
        $modern = Dom\XMLDocument::createFromString($xml, LIBXML_DTDATTR);
        foreach ([$legacy, $modern] as $document) {
            var_dump($document->documentElement->getAttribute('label'));
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: LIBXML_DTDATTR)->asXML());
    }
} finally {
    unlink($file);
}
