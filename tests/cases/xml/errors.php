<?php
// ---------------- parse errors: code, string, positions ----------------
foreach ([
    '<a><b></a>',
    '<a>',
    'not xml',
    '',
    '<a>&undefined;</a>',
    '<a>&#xZZ;</a>',
    '<a b="1" b="2"/>',
    '<a></b>',
    '<a><![CDATA[',
] as $doc) {
    $p = xml_parser_create();
    $ok = @xml_parse($p, $doc, true);
    $code = xml_get_error_code($p);
    echo json_encode($doc), ' ok=', var_export($ok, true), ' code=', $code,
        ' ', xml_error_string($code),
        ' line=', xml_get_current_line_number($p),
        ' col=', xml_get_current_column_number($p),
        ' byte=', xml_get_current_byte_index($p), "\n";
}

// ---------------- error strings for every error constant ----------------
foreach ([
    XML_ERROR_NONE,
    XML_ERROR_NO_MEMORY,
    XML_ERROR_SYNTAX,
    XML_ERROR_NO_ELEMENTS,
    XML_ERROR_INVALID_TOKEN,
    XML_ERROR_UNCLOSED_TOKEN,
    XML_ERROR_PARTIAL_CHAR,
    XML_ERROR_TAG_MISMATCH,
    XML_ERROR_DUPLICATE_ATTRIBUTE,
    XML_ERROR_JUNK_AFTER_DOC_ELEMENT,
    XML_ERROR_PARAM_ENTITY_REF,
    XML_ERROR_UNDEFINED_ENTITY,
    XML_ERROR_RECURSIVE_ENTITY_REF,
    XML_ERROR_ASYNC_ENTITY,
    XML_ERROR_BAD_CHAR_REF,
    XML_ERROR_BINARY_ENTITY_REF,
    XML_ERROR_ATTRIBUTE_EXTERNAL_ENTITY_REF,
    XML_ERROR_MISPLACED_XML_PI,
    XML_ERROR_UNKNOWN_ENCODING,
    XML_ERROR_INCORRECT_ENCODING,
    XML_ERROR_UNCLOSED_CDATA_SECTION,
    XML_ERROR_EXTERNAL_ENTITY_HANDLING,
] as $code) {
    var_dump(xml_error_string($code));
}

// ---------------- xml_parse recursion is an Error ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p) {
    try {
        xml_parse($p, '<x/>', false);
    } catch (Error $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}, null);
var_dump(xml_parse($p, '<a/>', true));

// ---------------- into_struct recursion only warns ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p) {
    var_dump(xml_parse_into_struct($p, '<x/>', $v));
}, null);
var_dump(xml_parse($p, '<a/>', true));

// ---------------- free while parsing ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p) {
    var_dump(xml_parser_free($p));
}, null);
var_dump(xml_parse($p, '<a/>', true));

// ---------------- changing handlers while parsing ----------------
$p = xml_parser_create();
xml_set_element_handler($p, function ($p) {
    try {
        xml_set_character_data_handler($p, null);
    } catch (Error $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}, null);
var_dump(xml_parse($p, '<a/>', true));
