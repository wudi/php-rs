<?php
$doc = <<<XML
<?xml version="1.0"?>
<root xmlns="urn:def" xmlns:p="urn:p">
  <p:child p:attr="v" plain="w"/>
  <plain/>
</root>
XML;

// ---------------- default separator is ':' ----------------
$p = xml_parser_create_ns();
xml_set_element_handler(
    $p,
    function ($p, $name, $attrs) {
        echo "start[$name] ", json_encode($attrs), "\n";
    },
    function ($p, $name) {
        echo "end[$name]\n";
    }
);
var_dump(xml_parse($p, $doc, true));

// ---------------- a custom separator qualifies both parts ----------------
$p = xml_parser_create_ns(null, '|');
xml_set_element_handler($p, function ($p, $name) {
    echo "start[$name]\n";
}, function ($p, $name) {
    echo "end[$name]\n";
});
xml_set_start_namespace_decl_handler($p, function ($p, $prefix, $uri) {
    echo "ns+ ", json_encode($prefix), " ", json_encode($uri), "\n";
});
xml_set_end_namespace_decl_handler($p, function ($p, $prefix) {
    echo "ns- ", json_encode($prefix), "\n";
});
var_dump(xml_parse($p, $doc, true));

// ---------------- the separator must be a single byte ----------------
try {
    var_dump(xml_parser_create_ns(null, 'ab'));
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- into_struct keeps the qualified names ----------------
$p = xml_parser_create_ns(null, '#');
xml_parse_into_struct($p, $doc, $vals, $index);
foreach ($vals as $v) {
    echo $v['tag'], ' ', $v['type'], "\n";
}
var_dump($index);
