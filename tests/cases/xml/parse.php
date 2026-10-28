<?php
// ---------------- element + character data handlers ----------------
$p = xml_parser_create();
var_dump($p instanceof XMLParser);
xml_set_element_handler(
    $p,
    function ($p, $name, $attrs) {
        echo "start $name ", json_encode($attrs), "\n";
    },
    function ($p, $name) {
        echo "end $name\n";
    }
);
xml_set_character_data_handler($p, function ($p, $data) {
    echo "cdata ", json_encode($data), "\n";
});
xml_set_processing_instruction_handler($p, function ($p, $target, $data) {
    echo "pi ", json_encode($target), " ", json_encode($data), "\n";
});
var_dump(xml_parse($p, '<?xml version="1.0"?><a x="1"><b>hi &amp; bye</b><c/></a><?tgt data?>', true));

// ---------------- default handler sees the raw markup ----------------
$p = xml_parser_create();
xml_set_default_handler($p, function ($p, $data) {
    echo "default ", json_encode($data), "\n";
});
var_dump(xml_parse($p, '<root at="v"><kid>t</kid><!--c--></root>', true));

// ---------------- xml_set_object with string method names ----------------
class Handler
{
    public function hStart($p, $name)
    {
        echo "obj start $name\n";
    }
    public function hEnd($p, $name)
    {
        echo "obj end $name\n";
    }
}
$p = xml_parser_create();
var_dump(xml_set_object($p, new Handler()));
var_dump(xml_set_element_handler($p, 'hStart', 'hEnd'));
var_dump(xml_parse($p, '<one><two/></one>', true));

// ---------------- unset a handler with null / "" ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p, $n) {
    echo "first $n\n";
}, null);
var_dump(xml_parse($p, '<r/>', true));
var_dump(xml_set_element_handler($p, null, null));
var_dump(xml_parse($p, '<r/>', true));

// ---------------- case folding option decides the tag case ----------------
$p = xml_parser_create();
xml_parser_set_option($p, XML_OPTION_CASE_FOLDING, 0);
xml_set_element_handler($p, function ($p, $n) {
    echo "case0 $n\n";
}, function () {});
var_dump(xml_parse($p, '<MiXeD/>', true));
xml_parser_set_option($p, XML_OPTION_CASE_FOLDING, 1);
var_dump(xml_parse($p, '<MiXeD/>', true));

// ---------------- parser object identity and clone refusal ----------------
$p = xml_parser_create();
$q = $p;
var_dump($p === $q);
try {
    clone $p;
} catch (Error $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    new XMLParser();
} catch (Error $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
