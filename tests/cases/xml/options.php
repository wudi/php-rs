<?php
// ---------------- get/set each option ----------------
$p = xml_parser_create();
foreach ([
    XML_OPTION_CASE_FOLDING,
    XML_OPTION_SKIP_WHITE,
    XML_OPTION_SKIP_TAGSTART,
    XML_OPTION_PARSE_HUGE,
    XML_OPTION_TARGET_ENCODING,
] as $opt) {
    var_dump(xml_parser_get_option($p, $opt));
}
foreach ([
    [XML_OPTION_CASE_FOLDING, false],
    [XML_OPTION_SKIP_WHITE, true],
    [XML_OPTION_SKIP_TAGSTART, 3],
    [XML_OPTION_PARSE_HUGE, true],
    [XML_OPTION_TARGET_ENCODING, 'ISO-8859-1'],
] as [$opt, $value]) {
    var_dump(xml_parser_set_option($p, $opt, $value));
}
foreach ([
    XML_OPTION_CASE_FOLDING,
    XML_OPTION_SKIP_WHITE,
    XML_OPTION_SKIP_TAGSTART,
    XML_OPTION_PARSE_HUGE,
    XML_OPTION_TARGET_ENCODING,
] as $opt) {
    var_dump(xml_parser_get_option($p, $opt));
}

// ---------------- value types and out-of-range values ----------------
$p = xml_parser_create();
var_dump(xml_parser_set_option($p, XML_OPTION_CASE_FOLDING, 1.5));
var_dump(xml_parser_set_option($p, XML_OPTION_SKIP_TAGSTART, -1));
var_dump(xml_parser_set_option($p, XML_OPTION_SKIP_TAGSTART, PHP_INT_MAX));
try {
    var_dump(xml_parser_set_option($p, XML_OPTION_TARGET_ENCODING, 'EBCDIC'));
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    var_dump(xml_parser_set_option($p, 99, 1));
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    var_dump(xml_parser_get_option($p, 99));
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- target encoding conversion ----------------
$p = xml_parser_create();
xml_parser_set_option($p, XML_OPTION_TARGET_ENCODING, 'ISO-8859-1');
xml_set_character_data_handler($p, function ($p, $data) {
    echo bin2hex($data), "\n";
});
var_dump(xml_parse($p, "<a>\xc3\xa9</a>", true));

$p = xml_parser_create();
xml_parser_set_option($p, XML_OPTION_TARGET_ENCODING, 'US-ASCII');
xml_set_character_data_handler($p, function ($p, $data) {
    echo bin2hex($data), "\n";
});
var_dump(xml_parse($p, "<a>\xc3\xa9</a>", true));

// ---------------- source encoding argument ----------------
foreach (['UTF-8', 'ISO-8859-1', 'US-ASCII', 'utf-8'] as $enc) {
    $p = xml_parser_create($enc);
    var_dump(xml_parser_get_option($p, XML_OPTION_TARGET_ENCODING));
}
try {
    xml_parser_create('EBCDIC');
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- PARSE_HUGE cannot change mid-parse, and depth is capped ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p) {
    try {
        xml_parser_set_option($p, XML_OPTION_PARSE_HUGE, true);
    } catch (Error $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}, null);
var_dump(xml_parse($p, '<a/>', true));
