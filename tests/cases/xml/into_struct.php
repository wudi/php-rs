<?php
// ---------------- values + index arrays ----------------
$doc = <<<XML
<?xml version="1.0"?>
<root a="1" b="two">
  <child x="y">text</child>
  <empty/>
  <nested><deep>d</deep></nested>
</root>
XML;
$p = xml_parser_create();
$vals = null;
$index = null;
var_dump(xml_parse_into_struct($p, $doc, $vals, $index));
var_dump($vals);
var_dump($index);

// ---------------- skip white ----------------
$p = xml_parser_create();
xml_parser_set_option($p, XML_OPTION_SKIP_WHITE, 1);
xml_parse_into_struct($p, $doc, $vals);
foreach ($vals as $v) {
    echo $v['tag'], ' ', $v['type'], ' ', $v['level'], "\n";
}

// ---------------- skip tag start ----------------
$p = xml_parser_create();
xml_parser_set_option($p, XML_OPTION_SKIP_TAGSTART, 1);
xml_parse_into_struct($p, '<ns:root><ns:kid/></ns:root>', $vals, $index);
var_dump($vals, $index);

// ---------------- cdata and entities ----------------
$doc = '<!DOCTYPE dtd [ <!ENTITY ref "ent"> ]><elt att="&ref;">a&amp;b<![CDATA[<raw>]]>&#65;</elt>';
$p = xml_parser_create();
xml_parse_into_struct($p, $doc, $vals);
var_dump($vals);

// ---------------- incomplete document keeps level bookkeeping ----------------
$p = xml_parser_create();
xml_parse_into_struct($p, '<a><b>', $vals, $index);
var_dump($vals, $index, xml_get_error_code($p));

// ---------------- non-array by-ref argument is refused ----------------
$p = xml_parser_create();
$notArray = 5;
try {
    var_dump(xml_parse_into_struct($p, '<a/>', $notArray));
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
var_dump($notArray);

// ---------------- index array is only filled when it stays an array ----------------
$p = xml_parser_create();
$vals = null;
$s = 'str';
var_dump(xml_parse_into_struct($p, '<a><b/></a>', $vals, $s));
var_dump($vals);
var_dump($s);
