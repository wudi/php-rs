#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_bom() {
    super::Case::new("dom/native_xml_bom.php", r#"<?php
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
"#)
        .check(r#"NULL
int(1)
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(7) "
é😀"
string(7) "
é😀"
string(5) "UTF-8"
int(2)
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(7) "
é😀"
string(7) "
é😀"
NULL
int(1)
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(8) "UTF-16LE"
string(236) "3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004c00450022003f003e000a003c0072006f006f0074003e000a00e9003dd800de3c002f0072006f006f0074003e00"
string(7) "
é😀"
string(7) "
é😀"
string(8) "UTF-16LE"
int(2)
string(8) "UTF-16LE"
string(236) "3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004c00450022003f003e000a003c0072006f006f0074003e000a00e9003dd800de3c002f0072006f006f0074003e00"
string(8) "UTF-16LE"
string(236) "3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004c00450022003f003e000a003c0072006f006f0074003e000a00e9003dd800de3c002f0072006f006f0074003e00"
string(7) "
é😀"
string(7) "
é😀"
NULL
int(1)
string(5) "UTF-8"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c726f6f743e0ac3a9f09f98803c2f726f6f743e"
string(8) "UTF-16BE"
string(236) "003c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004200450022003f003e000a003c0072006f006f0074003e000a00e9d83dde00003c002f0072006f006f0074003e"
string(7) "
é😀"
string(7) "
é😀"
string(8) "UTF-16BE"
int(2)
string(8) "UTF-16BE"
string(236) "003c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004200450022003f003e000a003c0072006f006f0074003e000a00e9d83dde00003c002f0072006f006f0074003e"
string(8) "UTF-16BE"
string(236) "003c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004200450022003f003e000a003c0072006f006f0074003e000a00e9d83dde00003c002f0072006f006f0074003e"
string(7) "
é😀"
string(7) "
é😀"
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_encodings() {
    super::Case::new("dom/native_xml_encodings.php", r#"<?php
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
"#)
        .check(r#"string(12) "Windows-1251"
int(2)
string(8) "d096d0b0"
string(10) "0ad096d0b0"
string(128) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2257696e646f77732d31323531223f3e0a3c7220613d22c6e0223e0ac6e03c2f723e0a"
string(12) "Windows-1251"
int(2)
string(8) "d096d0b0"
string(10) "0ad096d0b0"
string(128) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2257696e646f77732d31323531223f3e0a3c7220613d22c6e0223e0ac6e03c2f723e0a"
string(12) "Windows-1251"
int(2)
string(8) "d096d0b0"
string(10) "0ad096d0b0"
string(126) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2257696e646f77732d31323531223f3e0a3c7220613d22c6e0223e0ac6e03c2f723e"
string(12) "Windows-1251"
int(2)
string(8) "d096d0b0"
string(10) "0ad096d0b0"
string(126) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2257696e646f77732d31323531223f3e0a3c7220613d22c6e0223e0ac6e03c2f723e"
string(10) "0ad096d0b0"
string(10) "0ad096d0b0"
string(12) "Windows-1251"
string(8) "d096d0b0"
string(12) "windows-1252"
int(2)
string(10) "e282acc2a3"
string(12) "0ae282acc2a3"
string(128) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d31323532223f3e0a3c7220613d2280a3223e0a80a33c2f723e0a"
string(12) "windows-1252"
int(2)
string(10) "e282acc2a3"
string(12) "0ae282acc2a3"
string(128) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d31323532223f3e0a3c7220613d2280a3223e0a80a33c2f723e0a"
string(12) "windows-1252"
int(2)
string(10) "e282acc2a3"
string(12) "0ae282acc2a3"
string(126) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d31323532223f3e0a3c7220613d2280a3223e0a80a33c2f723e"
string(12) "windows-1252"
int(2)
string(10) "e282acc2a3"
string(12) "0ae282acc2a3"
string(126) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d31323532223f3e0a3c7220613d2280a3223e0a80a33c2f723e"
string(12) "0ae282acc2a3"
string(12) "0ae282acc2a3"
string(12) "windows-1252"
string(10) "e282acc2a3"
string(10) "ISO-8859-1"
int(2)
string(8) "c280c3a9"
string(10) "0ac280c3a9"
string(124) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c7220613d2280e9223e0a80e93c2f723e0a"
string(10) "ISO-8859-1"
int(2)
string(8) "c280c3a9"
string(10) "0ac280c3a9"
string(124) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c7220613d2280e9223e0a80e93c2f723e0a"
string(10) "ISO-8859-1"
int(2)
string(8) "c280c3a9"
string(10) "0ac280c3a9"
string(122) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c7220613d2280e9223e0a80e93c2f723e"
string(10) "ISO-8859-1"
int(2)
string(8) "c280c3a9"
string(10) "0ac280c3a9"
string(122) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c7220613d2280e9223e0a80e93c2f723e"
string(10) "0ac280c3a9"
string(10) "0ac280c3a9"
string(10) "ISO-8859-1"
string(8) "c280c3a9"
string(8) "US-ASCII"
int(2)
string(4) "6162"
string(6) "0a6162"
string(120) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2255532d4153434949223f3e0a3c7220613d226162223e0a61623c2f723e0a"
string(8) "US-ASCII"
int(2)
string(4) "6162"
string(6) "0a6162"
string(120) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2255532d4153434949223f3e0a3c7220613d226162223e0a61623c2f723e0a"
string(8) "US-ASCII"
int(2)
string(4) "6162"
string(6) "0a6162"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2255532d4153434949223f3e0a3c7220613d226162223e0a61623c2f723e"
string(8) "US-ASCII"
int(2)
string(4) "6162"
string(6) "0a6162"
string(118) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2255532d4153434949223f3e0a3c7220613d226162223e0a61623c2f723e"
string(6) "0a6162"
string(6) "0a6162"
string(8) "US-ASCII"
string(4) "6162"
string(5) "UTF-8"
int(2)
string(4) "c3a9"
string(6) "0ac3a9"
string(114) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c7220613d22c3a9223e0ac3a93c2f723e0a"
string(5) "UTF-8"
int(2)
string(4) "c3a9"
string(6) "0ac3a9"
string(114) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c7220613d22c3a9223e0ac3a93c2f723e0a"
string(5) "UTF-8"
int(2)
string(4) "c3a9"
string(6) "0ac3a9"
string(112) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c7220613d22c3a9223e0ac3a93c2f723e"
string(5) "UTF-8"
int(2)
string(4) "c3a9"
string(6) "0ac3a9"
string(112) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d225554462d38223f3e0a3c7220613d22c3a9223e0ac3a93c2f723e"
string(6) "0ac3a9"
string(6) "0ac3a9"
string(5) "UTF-8"
string(4) "c3a9"
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd() {
    super::Case::new("dom/native_xml_external_dtd.php", r#"<?php
// requires: dom simplexml

$directory = __DIR__;
$temp = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
unlink($temp);
mkdir($temp);
$base = $temp . '/input.xml';
try {
    $xml = '<!DOCTYPE root SYSTEM "' . $directory . '/native_xml_external.dtd">'
        . '<root><item key="x">text</item></root>';
    $withInternal = '<!DOCTYPE root SYSTEM "native_xml_external.dtd" ['
        . '<!ATTLIST item source CDATA "internal">]>'
        . '<root><item key="x">&greeting;</item></root>';
    foreach ([0, LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $before = fopen('php://memory', 'r');
        $legacy->loadXML($xml, $flags);
        $after = fopen('php://memory', 'r');
        var_dump(get_resource_id($after) - get_resource_id($before));
        fclose($before);
        fclose($after);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $doc) {
            $item = $doc->documentElement->firstChild;
            var_dump($item->getAttribute('source'), $item->hasAttribute('source'),
                $doc->getElementById('x')?->nodeName);
            echo str_replace($directory, '__DIR__', $doc->saveXML()), "\n";
        }
    }
    // A local document resolves a relative system identifier beside itself.
    copy($directory . '/native_xml_external.dtd', $temp . '/native_xml_external.dtd');
    file_put_contents($base, $withInternal);
    $legacy = new DOMDocument;
    $legacy->load($base, LIBXML_DTDATTR);
    $modern = Dom\XMLDocument::createFromFile($base, LIBXML_DTDATTR);
    foreach ([$legacy, $modern] as $doc) {
        var_dump($doc->doctype->internalSubset, $doc->getElementById('x')->textContent);
        echo str_replace($directory, '__DIR__', $doc->saveXML()), "\n";
    }
    echo str_replace($directory, '__DIR__', simplexml_load_file($base, options: LIBXML_DTDATTR)->asXML());
} finally {
    unlink($base);
    unlink($temp . '/native_xml_external.dtd');
    rmdir($temp);
}
"#)
        .with_script()
        .fixture("dom/native_xml_external.dtd", include_bytes!("../../../../tests/cases/dom/native_xml_external.dtd"))
        .check(r#"int(1)
string(0) ""
bool(false)
NULL
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x">text</item></root>

NULL
bool(false)
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x">text</item></root>
int(2)
string(8) "external"
bool(true)
string(4) "item"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x">text</item></root>

NULL
bool(false)
string(4) "item"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x">text</item></root>
int(2)
string(8) "external"
bool(true)
string(4) "item"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x" source="external" other="extra">text</item></root>

string(8) "external"
bool(true)
string(4) "item"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "__DIR__/native_xml_external.dtd">
<root><item key="x" source="external" other="extra">text</item></root>
string(40) "<!ATTLIST item source CDATA "internal">
"
string(5) "hello"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "native_xml_external.dtd" [
<!ATTLIST item source CDATA "internal">
]>
<root><item key="x" source="internal" other="extra">&greeting;</item></root>

string(40) "<!ATTLIST item source CDATA "internal">
"
string(5) "hello"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "native_xml_external.dtd" [
<!ATTLIST item source CDATA "internal">
]>
<root><item key="x" source="internal" other="extra">&greeting;</item></root>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "native_xml_external.dtd" [
<!ATTLIST item source CDATA "internal">
]>
<root><item key="x" source="internal" other="extra">&greeting;</item></root>
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd_encodings() {
    super::Case::new("dom/native_xml_external_dtd_encodings.php", r#"<?php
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
"#)
        .check(r#"string(5) "café"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="caf&#xE9;"/>

string(5) "café"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="café"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="caf&#xE9;"/>
string(5) "café"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="caf&#xE9;"/>

string(5) "café"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="café"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="caf&#xE9;"/>
string(3) "€"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#x20AC;"/>

string(3) "€"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="€"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#x20AC;"/>
string(2) "é"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#xE9;"/>

string(2) "é"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="é"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#xE9;"/>
string(2) "é"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#xE9;"/>

string(2) "é"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="é"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root label="&#xE9;"/>
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd_parameter_fields() {
    super::Case::new("dom/native_xml_external_dtd_parameter_fields.php", r#"<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<!ENTITY % model "(item+)">
<!ENTITY % choices "one | two">
<!ENTITY % default "'one'">
<!ENTITY % attributes "key ID #IMPLIED">
<!ELEMENT root %model;>
<!ELEMENT item EMPTY>
<!ATTLIST item mode (%choices;) %default; %attributes; literal CDATA "100%choices;">
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root><item key="x"/></root>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $item = $document->getElementById('x');
            var_dump($item?->nodeName, $item?->getAttribute('mode'), $item?->getAttribute('literal'));
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
"#)
        .check(r#"string(4) "item"
string(3) "one"
string(12) "100%choices;"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x"/></root>

string(4) "item"
NULL
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x"/></root>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x"/></root>
string(4) "item"
string(3) "one"
string(12) "100%choices;"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x" mode="one" literal="100%choices;"/></root>

string(4) "item"
string(3) "one"
string(12) "100%choices;"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x" mode="one" literal="100%choices;"/></root>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root><item key="x" mode="one" literal="100%choices;"/></root>
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd_parameter_files() {
    super::Case::new(
        "dom/native_xml_external_dtd_parameter_files.php",
        r#"<?php
// requires: dom simplexml

$dir = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
unlink($dir);
mkdir($dir);
mkdir($dir . '/nested');

try {
    file_put_contents($dir . '/root.dtd', <<<'DTD'
<!ENTITY % first SYSTEM "nested/first.dtd">
<!ENTITY % unused SYSTEM "missing.dtd">
%first;
%second;
DTD);
    file_put_contents($dir . '/nested/first.dtd', <<<'DTD'
<?xml encoding="UTF-8"?>
<!ENTITY % second PUBLIC "-//Example//DTD Second//EN" "second.dtd">
<!ATTLIST root first CDATA "one">
DTD);
    file_put_contents($dir . '/nested/second.dtd',
        "<?xml encoding='ISO-8859-1'?><!ATTLIST root second CDATA 'caf\xe9'>");
    $xml = '<!DOCTYPE root SYSTEM "' . $dir . '/root.dtd"><root/>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $before = fopen('php://memory', 'r');
        $legacy->loadXML($xml, $flags);
        $after = fopen('php://memory', 'r');
        var_dump(get_resource_id($after) - get_resource_id($before));
        fclose($before);
        fclose($after);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $root = $document->documentElement;
            var_dump($root->getAttribute('first'), $root->getAttribute('second'));
            echo str_replace($dir, 'external', $document->saveXML()), "\n";
        }
        echo str_replace($dir, 'external', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($dir . '/root.dtd');
    unlink($dir . '/nested/first.dtd');
    unlink($dir . '/nested/second.dtd');
    rmdir($dir . '/nested');
    rmdir($dir);
}
"#,
    )
    .check(
        r#"int(4)
string(3) "one"
string(5) "café"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root/>

NULL
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root/>
int(4)
string(3) "one"
string(5) "café"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root first="one" second="caf&#xE9;"/>

string(3) "one"
string(5) "café"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root first="one" second="café"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external/root.dtd">
<root first="one" second="caf&#xE9;"/>
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd_parameters() {
    super::Case::new("dom/native_xml_external_dtd_parameters.php", r#"<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<!ENTITY % attributes '<!ATTLIST root flag CDATA "expanded">'>
<!ENTITY % enabled "INCLUDE">
<!ENTITY % disabled "IGNORE">
<![%enabled;[
%attributes;
<!ENTITY greeting "hello">
]]>
<![%disabled;[
<!ATTLIST root hidden CDATA "ignored">
]]>
<!ENTITY % greeting "separate parameter entity">
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root>&greeting;</root>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $root = $document->documentElement;
            var_dump($root->getAttribute('flag'), $root->hasAttribute('hidden'), $root->textContent);
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
"#)
        .check(r#"string(8) "expanded"
bool(false)
string(5) "hello"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root>&greeting;</root>

NULL
bool(false)
string(5) "hello"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root>&greeting;</root>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root>&greeting;</root>
string(8) "expanded"
bool(false)
string(5) "hello"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root flag="expanded">&greeting;</root>

string(8) "expanded"
bool(false)
string(5) "hello"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root flag="expanded">&greeting;</root>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root flag="expanded">&greeting;</root>
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_external_dtd_sections() {
    super::Case::new("dom/native_xml_external_dtd_sections.php", r#"<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<![IGNORE[
<!ATTLIST root hidden CDATA "ignored">
<![INCLUDE[<!ATTLIST root nested CDATA "ignored">]]>
]]>
<![ INCLUDE [
<!-- literal <![ and ]]> -->
<?dtd processing instruction?>
<!ATTLIST root first CDATA "included">
<![IGNORE[arbitrary < text & % and <![nested]]> text]]>
<![INCLUDE[
<!ATTLIST root second CDATA "nested">
<!ENTITY greeting "hello ]]>">
]]>
]]>
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root/>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            foreach (['hidden', 'nested', 'first', 'second'] as $name) {
                var_dump($document->documentElement->getAttribute($name));
            }
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
"#)
        .check(r#"string(0) ""
string(0) ""
string(8) "included"
string(6) "nested"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root/>

NULL
NULL
NULL
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root/>
string(0) ""
string(0) ""
string(8) "included"
string(6) "nested"
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root first="included" second="nested"/>

NULL
NULL
string(8) "included"
string(6) "nested"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root first="included" second="nested"/>
<?xml version="1.0"?>
<!DOCTYPE root SYSTEM "external.dtd">
<root first="included" second="nested"/>
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml", feature = "ext-zlib"))]
#[test]
fn native_xml_files() {
    super::Case::new("dom/native_xml_files.php", r#"<?php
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
"#)
        .check(r#"bool(true)
bool(true)
string(82) "<?xml version="1.0"?>
<root xmlns:p="urn:test">
<p:child>&#xE9;</p:child>
</root>
"
bool(true)
string(94) "<?xml version="1.0" encoding="UTF-8"?>
<root xmlns:p="urn:test">
<p:child>é</p:child>
</root>"
int(2)
string(10) "./link.xml"
string(2) "é"
string(10) "./link.xml"
string(2) "é"
bool(true)
bool(true)
bool(true)
bool(true)
string(2) "é"
bool(true)
string(2) "é"
bool(true)
bool(true)
bool(true)
bool(true)
string(2) "é"
bool(true)
string(2) "é"
bool(true)
bool(true)
bool(true)
bool(true)
string(2) "é"
bool(true)
string(2) "é"
bool(true)
bool(true)
string(5) "été"
int(3)
bool(true)
string(5) "été"
bool(true)
string(5) "été"
bool(true)
string(5) "été"
bool(true)
bool(true)
string(5) "été"
int(3)
bool(true)
string(5) "été"
bool(true)
string(5) "été"
bool(true)
string(5) "été"
string(24) "compress.zlib://link.xml"
string(8) "urn:test"
bool(true)
bool(true)
bool(true)
string(8) "urn:test"
int(3)
bool(true)
string(2) "é"
bool(true)
string(2) "é"
bool(true)
bool(true)
bool(true)
string(8) "urn:test"
int(3)
bool(true)
string(2) "é"
bool(true)
string(2) "é"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-dom")]
#[test]
fn native_xml_utf16_output() {
    super::Case::new("dom/native_xml_utf16_output.php", r#"<?php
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
"#)
        .check(r#"fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3dd800defffe
fffe3dd800defffe
fffe3dd800defffe
fffe6e0061006d0065003d002200e9002200fffe
fffe6e0061006d0065003d002200e9002200fffe
fffe6e0061006d0065003d002200e9002200fffe
int(148)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
int(148)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
int(162)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00fffe
fffe3dd800defffe
fffe3dd800defffe
fffe3dd800defffe
fffe6e0061006d0065003d002200e9002200fffe
fffe6e0061006d0065003d002200e9002200fffe
fffe6e0061006d0065003d002200e9002200fffe
int(148)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
int(148)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079002f003e003dd800de3c002f0072006f006f0074003e00
int(162)
fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022007500740066002d003100360022003f003e000a003c0072006f006f00740020006e0061006d0065003d002200e90022003e003c0065006d007000740079003e003c002f0065006d007000740079003e003dd800de3c002f0072006f006f0074003e00
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-dom")]
#[test]
fn replaced_tree_is_freed() {
    super::Case::new(
        "dom/replaced_tree_is_freed.php",
        r#"<?php
// The tree a load replaces is not leaked. A wrapper taken before loadXML()
// keeps the old tree alive, and when that wrapper goes the old tree is freed
// with its DocRef. Pinned from both sides: the old tree is still reachable
// through the wrapper, and the per-replace cost is a constant, so usage does
// not climb with the number of replaces (a leaked tree would add ~a document
// per round, and the two figures below would separate).
$big = '<r>' . str_repeat('<a>0123456789</a>', 5000) . '</r>';

function replaces($n, $big) {
    $doc = new DOMDocument();
    $doc->loadXML('<start/>');
    $root = $doc->documentElement;       // wrapper on the tree being replaced
    $doc->loadXML('<new/>');
    $first = $root->ownerDocument;       // the old document, kept alive here
    $same = $first->documentElement === $root;
    for ($i = 0; $i < $n; $i++) {
        $doc->loadXML($big);
        $doc->loadXML('<new/>');
    }
    gc_collect_cycles();
    $used = memory_get_usage();
    unset($first, $root);
    gc_collect_cycles();
    return [$same, $used - memory_get_usage()];
}

[$same, $released] = replaces(10, $big);
echo 'old tree reachable: ', var_export($same, true), "\n";
echo 'old tree released when the wrapper goes: ', var_export($released > 0, true), "\n";
$small = replaces(10, $big)[1];
$large = replaces(200, $big)[1];
echo 'bounded across replaces: ', var_export($large < $small + 20000, true), "\n";
"#,
    )
    .check(
        r#"old tree reachable: true
old tree released when the wrapper goes: true
bounded across replaces: true
"#
        .as_bytes(),
        0,
    );
}
