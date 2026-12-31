#[cfg(feature = "ext-xml")]
#[test]
fn errors() {
    let (unclosed, empty, cdata) = if super::libxml_2_15() {
        (
            r#""<a>" ok=0 code=77 Tag not finished line=1 col=4 byte=3
"#,
            r#""" ok=0 code=4 Not well-formed (invalid token) line=1 col=1 byte=0
"#,
            r#""<a><![CDATA[" ok=0 code=63 CDATA not finished line=1 col=13 byte=12
"#,
        )
    } else {
        (
            r#""<a>" ok=0 code=5 Invalid document end line=1 col=1 byte=0
"#,
            r#""" ok=0 code=5 Invalid document end line=1 col=1 byte=0
"#,
            r#""<a><![CDATA[" ok=0 code=5 Invalid document end line=1 col=13 byte=12
"#,
        )
    };
    super::assert_php(
        r#"<?php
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
"#,
        [
            r#""<a><b><\/a>" ok=0 code=76 Mismatched tag line=1 col=11 byte=10
"#,
            unclosed,
            r#""not xml" ok=0 code=4 Not well-formed (invalid token) line=1 col=1 byte=0
"#,
            empty,
            r#""<a>&undefined;<\/a>" ok=0 code=26 Undeclared entity error line=1 col=15 byte=14
"<a>&#xZZ;<\/a>" ok=0 code=9 Invalid character line=1 col=7 byte=6
"<a b=\"1\" b=\"2\"\/>" ok=0 code=42 Attribute redefined line=1 col=17 byte=16
"<a><\/b>" ok=0 code=76 Mismatched tag line=1 col=8 byte=7
"#,
            cdata,
            r#"string(8) "No error"
string(9) "No memory"
string(22) "Invalid document start"
string(14) "Empty document"
string(31) "Not well-formed (invalid token)"
string(20) "Invalid document end"
string(39) "Invalid hexadecimal character reference"
string(35) "Invalid decimal character reference"
string(27) "Invalid character reference"
string(17) "Invalid character"
string(22) "XML_ERR_CHARREF_AT_EOF"
string(25) "XML_ERR_CHARREF_IN_PROLOG"
string(25) "XML_ERR_CHARREF_IN_EPILOG"
string(22) "XML_ERR_CHARREF_IN_DTD"
string(24) "XML_ERR_ENTITYREF_AT_EOF"
string(27) "XML_ERR_ENTITYREF_IN_PROLOG"
string(27) "XML_ERR_ENTITYREF_IN_EPILOG"
string(24) "XML_ERR_ENTITYREF_IN_DTD"
string(30) "PEReference at end of document"
string(21) "PEReference in prolog"
string(21) "PEReference in epilog"
string(60) "PEReference: forbidden within markup decl in internal subset"
Error: Parser must not be called recursively
int(1)

Warning: xml_parse_into_struct(): Parser must not be called recursively in /case.php on line 66
bool(false)
int(1)

Deprecated: Function xml_parser_free() is deprecated since 8.5, as it has no effect since PHP 8.0 in /case.php on line 73

Warning: xml_parser_free(): Parser cannot be freed while it is parsing in /case.php on line 73
bool(false)
int(1)
Error: Cannot change handlers while parsing
int(1)
"#,
        ].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xml")]
#[test]
fn into_struct() {
    let unclosed = if super::libxml_2_15() {
        r#"int(77)
"#
    } else {
        r#"int(5)
"#
    };
    super::assert_php(
        r#"<?php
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
"#,
        [
            r#"int(1)
array(10) {
  [0]=>
  array(5) {
    ["tag"]=>
    string(4) "ROOT"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(1)
    ["attributes"]=>
    array(2) {
      ["A"]=>
      string(1) "1"
      ["B"]=>
      string(3) "two"
    }
    ["value"]=>
    string(3) "
  "
  }
  [1]=>
  array(5) {
    ["tag"]=>
    string(5) "CHILD"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(2)
    ["attributes"]=>
    array(1) {
      ["X"]=>
      string(1) "y"
    }
    ["value"]=>
    string(4) "text"
  }
  [2]=>
  array(4) {
    ["tag"]=>
    string(4) "ROOT"
    ["value"]=>
    string(3) "
  "
    ["type"]=>
    string(5) "cdata"
    ["level"]=>
    int(1)
  }
  [3]=>
  array(3) {
    ["tag"]=>
    string(5) "EMPTY"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(2)
  }
  [4]=>
  array(4) {
    ["tag"]=>
    string(4) "ROOT"
    ["value"]=>
    string(3) "
  "
    ["type"]=>
    string(5) "cdata"
    ["level"]=>
    int(1)
  }
  [5]=>
  array(3) {
    ["tag"]=>
    string(6) "NESTED"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(2)
  }
  [6]=>
  array(4) {
    ["tag"]=>
    string(4) "DEEP"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(3)
    ["value"]=>
    string(1) "d"
  }
  [7]=>
  array(3) {
    ["tag"]=>
    string(6) "NESTED"
    ["type"]=>
    string(5) "close"
    ["level"]=>
    int(2)
  }
  [8]=>
  array(4) {
    ["tag"]=>
    string(4) "ROOT"
    ["value"]=>
    string(1) "
"
    ["type"]=>
    string(5) "cdata"
    ["level"]=>
    int(1)
  }
  [9]=>
  array(3) {
    ["tag"]=>
    string(4) "ROOT"
    ["type"]=>
    string(5) "close"
    ["level"]=>
    int(1)
  }
}
array(5) {
  ["ROOT"]=>
  array(5) {
    [0]=>
    int(0)
    [1]=>
    int(2)
    [2]=>
    int(4)
    [3]=>
    int(8)
    [4]=>
    int(9)
  }
  ["CHILD"]=>
  array(1) {
    [0]=>
    int(1)
  }
  ["EMPTY"]=>
  array(1) {
    [0]=>
    int(3)
  }
  ["NESTED"]=>
  array(2) {
    [0]=>
    int(5)
    [1]=>
    int(7)
  }
  ["DEEP"]=>
  array(1) {
    [0]=>
    int(6)
  }
}
ROOT open 1
CHILD complete 2
EMPTY complete 2
NESTED open 2
DEEP complete 3
NESTED close 2
ROOT close 1
array(3) {
  [0]=>
  array(3) {
    ["tag"]=>
    string(6) "S:ROOT"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(1)
  }
  [1]=>
  array(3) {
    ["tag"]=>
    string(5) "S:KID"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(2)
  }
  [2]=>
  array(3) {
    ["tag"]=>
    string(6) "S:ROOT"
    ["type"]=>
    string(5) "close"
    ["level"]=>
    int(1)
  }
}
array(2) {
  ["S:ROOT"]=>
  array(2) {
    [0]=>
    int(0)
    [1]=>
    int(2)
  }
  ["S:KID"]=>
  array(1) {
    [0]=>
    int(1)
  }
}
array(1) {
  [0]=>
  array(5) {
    ["tag"]=>
    string(3) "ELT"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(1)
    ["attributes"]=>
    array(1) {
      ["ATT"]=>
      string(3) "ent"
    }
    ["value"]=>
    string(9) "a&b<raw>A"
  }
}
array(2) {
  [0]=>
  array(3) {
    ["tag"]=>
    string(1) "A"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(1)
  }
  [1]=>
  array(3) {
    ["tag"]=>
    string(1) "B"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(2)
  }
}
array(2) {
  ["A"]=>
  array(1) {
    [0]=>
    int(0)
  }
  ["B"]=>
  array(1) {
    [0]=>
    int(1)
  }
}
"#,
            unclosed,
            r#"int(1)
array(1) {
  [0]=>
  array(3) {
    ["tag"]=>
    string(1) "A"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(1)
  }
}
int(1)
array(3) {
  [0]=>
  array(3) {
    ["tag"]=>
    string(1) "A"
    ["type"]=>
    string(4) "open"
    ["level"]=>
    int(1)
  }
  [1]=>
  array(3) {
    ["tag"]=>
    string(1) "B"
    ["type"]=>
    string(8) "complete"
    ["level"]=>
    int(2)
  }
  [2]=>
  array(3) {
    ["tag"]=>
    string(1) "A"
    ["type"]=>
    string(5) "close"
    ["level"]=>
    int(1)
  }
}
array(2) {
  ["A"]=>
  array(2) {
    [0]=>
    int(0)
    [1]=>
    int(2)
  }
  ["B"]=>
  array(1) {
    [0]=>
    int(1)
  }
}
"#,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xml")]
#[test]
fn namespaces() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"start[URN:DEF:ROOT] []
start[URN:P:CHILD] {"URN:P:ATTR":"v","PLAIN":"w"}
end[URN:P:CHILD]
start[URN:DEF:PLAIN] []
end[URN:DEF:PLAIN]
end[URN:DEF:ROOT]
int(1)
ns+ false "urn:def"
ns+ "p" "urn:p"
start[URN:DEF|ROOT]
start[URN:P|CHILD]
end[URN:P|CHILD]
start[URN:DEF|PLAIN]
end[URN:DEF|PLAIN]
end[URN:DEF|ROOT]
int(1)
object(XMLParser)#6 (0) {
}
URN:DEF#ROOT open
URN:P#CHILD complete
URN:DEF#ROOT cdata
URN:DEF#PLAIN complete
URN:DEF#ROOT cdata
URN:DEF#ROOT close
array(3) {
  ["URN:DEF#ROOT"]=>
  array(4) {
    [0]=>
    int(0)
    [1]=>
    int(2)
    [2]=>
    int(4)
    [3]=>
    int(5)
  }
  ["URN:P#CHILD"]=>
  array(1) {
    [0]=>
    int(1)
  }
  ["URN:DEF#PLAIN"]=>
  array(1) {
    [0]=>
    int(3)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xml")]
#[test]
fn options() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(true)
bool(false)
int(0)
bool(false)
string(5) "UTF-8"
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
int(3)
bool(true)
string(10) "ISO-8859-1"

Warning: xml_parser_set_option(): Argument #3 ($value) must be of type string|int|bool, float given in /case.php on line 34
bool(true)

Warning: xml_parser_set_option(): Argument #3 ($value) must be between 0 and 2147483647 for option XML_OPTION_SKIP_TAGSTART in /case.php on line 35
bool(false)

Warning: xml_parser_set_option(): Argument #3 ($value) must be between 0 and 2147483647 for option XML_OPTION_SKIP_TAGSTART in /case.php on line 36
bool(false)
ValueError: xml_parser_set_option(): Argument #3 ($value) is not a supported target encoding
ValueError: xml_parser_set_option(): Argument #2 ($option) must be a XML_OPTION_* constant
ValueError: xml_parser_get_option(): Argument #2 ($option) must be a XML_OPTION_* constant
e9
int(1)
3f
int(1)
string(5) "UTF-8"
string(10) "ISO-8859-1"
string(8) "US-ASCII"
string(5) "UTF-8"
ValueError: xml_parser_create(): Argument #1 ($encoding) is not a supported source encoding
Error: Cannot change option XML_OPTION_PARSE_HUGE while parsing
int(1)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xml")]
#[test]
fn parse() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(true)
start A {"X":"1"}
start B []
cdata "hi "
cdata "&"
cdata " bye"
end B
start C []
end C
end A
pi "tgt" "data"
int(1)
default "<root at=\"v\">"
default "<kid>"
default "t"
default "<\/kid>"
default "<!--c-->"
default "<\/root>"
int(1)

Deprecated: Function xml_set_object() is deprecated since 8.4, provide a proper method callable to xml_set_*_handler() functions in /case.php on line 42
bool(true)

Deprecated: xml_set_element_handler(): Passing non-callable strings is deprecated since 8.4 in /case.php on line 43
bool(true)
obj start ONE
obj start TWO
obj end TWO
obj end ONE
int(1)
first R
int(1)
bool(true)
int(0)
case0 MiXeD
int(1)
int(0)
bool(true)
Error: Trying to clone an uncloneable object of class XMLParser
Error: Cannot directly construct XMLParser, use xml_parser_create() or xml_parser_create_ns() instead
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-simplexml", feature = "ext-xml"))]
#[test]
fn simplexml_empty_namespace() {
    super::assert_php(
        r#"<?php
$root = new SimpleXMLElement('<doc xmlns="urn:root" xmlns:p="urn:old"/>');
$first = $root->addChild('p:plain', 'one', '');
$first->addChild('child', 'two');
$second = $root->addChild('clean', 'three', '');
$third = $root->addChild('q:bound', 'four', 'urn:other');
echo $root->asXML();
foreach ([$first, $second, $third] as $child) {
    var_dump($child->getName(), (string) $child);
}
"#,
        r#"<?xml version="1.0"?>
<doc xmlns="urn:root" xmlns:p="urn:old"><plain xmlns:p="">one<child>two</child></plain><clean xmlns="">three</clean><q:bound xmlns:q="urn:other">four</q:bound></doc>
string(5) "plain"
string(3) "one"
string(5) "clean"
string(5) "three"
string(5) "bound"
string(4) "four"
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-simplexml", feature = "ext-xml"))]
#[test]
fn simplexml_handles() {
    super::assert_php(
        r#"<?php
// The object handles var_dump prints: SimpleXML views take store slots in the
// order PHP allocates and frees them. A chain fetch frees each intermediate
// view as soon as the next fetch has read it, foreach's wrapper slot is taken
// before rewind() builds the first child, and the get_properties table stays
// on the object (so an array cast's views outlive the cast).
$xml = '<people><person name="Joe"></person><person name="Boe"/></people>';
$p = simplexml_load_string($xml);

var_dump($p->person['name']);
$p->person[0]['name'] = $p->person[0]['name'] . 'Foo';
var_dump($p->person[0]['name']);
$p->person[0]['name'] .= 'Bar';
var_dump($p->person[0]['name']);

foreach ($p->person as $one) {
    var_dump($one, $one['name']);
}
unset($one);

// the array cast caches its table on the object
$cast = (array) $p;
var_dump($cast);
var_dump((array) $p);
unset($cast);

// a second dump of the same tree reuses the handles the first one freed
var_dump($p->person);

// an uninitialized view: GET_NODE throws, then the value check chains its
// own TypeError over that Error (gh12929)
$u = new SimpleXMLElement('<a/>');
$plain = new SimpleXMLElement('<a/>');
try {
    (function () {
        $o = new ReflectionClass(SimpleXMLElement::class);
        $fresh = $o->newInstanceWithoutConstructor();
        $fresh->foo = fopen('php://memory', 'r');
    })();
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
?>
"#,
        r#"object(SimpleXMLElement)#3 (1) {
  [0]=>
  string(3) "Joe"
}
object(SimpleXMLElement)#2 (1) {
  [0]=>
  string(6) "JoeFoo"
}
object(SimpleXMLElement)#3 (1) {
  [0]=>
  string(9) "JoeFooBar"
}
object(SimpleXMLElement)#4 (1) {
  ["@attributes"]=>
  array(1) {
    ["name"]=>
    string(9) "JoeFooBar"
  }
}
object(SimpleXMLElement)#5 (1) {
  [0]=>
  string(9) "JoeFooBar"
}
object(SimpleXMLElement)#5 (1) {
  ["@attributes"]=>
  array(1) {
    ["name"]=>
    string(3) "Boe"
  }
}
object(SimpleXMLElement)#4 (1) {
  [0]=>
  string(3) "Boe"
}
array(1) {
  ["person"]=>
  array(2) {
    [0]=>
    object(SimpleXMLElement)#5 (1) {
      ["@attributes"]=>
      array(1) {
        ["name"]=>
        string(9) "JoeFooBar"
      }
    }
    [1]=>
    object(SimpleXMLElement)#2 (1) {
      ["@attributes"]=>
      array(1) {
        ["name"]=>
        string(3) "Boe"
      }
    }
  }
}
array(1) {
  ["person"]=>
  array(2) {
    [0]=>
    object(SimpleXMLElement)#3 (1) {
      ["@attributes"]=>
      array(1) {
        ["name"]=>
        string(9) "JoeFooBar"
      }
    }
    [1]=>
    object(SimpleXMLElement)#4 (1) {
      ["@attributes"]=>
      array(1) {
        ["name"]=>
        string(3) "Boe"
      }
    }
  }
}
object(SimpleXMLElement)#2 (1) {
  ["@attributes"]=>
  array(1) {
    ["name"]=>
    string(9) "JoeFooBar"
  }
}
TypeError: It's not possible to assign a complex type to properties, resource given
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xml")]
#[test]
fn strict_types() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);

// ---------------- rejected handler types ----------------
$p = xml_parser_create();
foreach ([true, 10, 1.5, new stdClass(), []] as $bad) {
    try {
        xml_set_element_handler($p, $bad, null);
    } catch (TypeError $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
    try {
        xml_set_processing_instruction_handler($p, $bad);
    } catch (TypeError $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
try {
    xml_set_object($p, true);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    xml_set_element_handler(new stdClass(), null, null);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- a non-callable string needs xml_set_object() ----------------
try {
    xml_set_element_handler($p, 'no_such_method', null);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
xml_set_object($p, new stdClass());
try {
    xml_set_element_handler($p, 'no_such_method', null);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- empty strings unset the handler ----------------
class H
{
    public function onStart($p, $n)
    {
        echo "start $n\n";
    }
}
$p = xml_parser_create();
xml_set_object($p, new H());
var_dump(xml_set_element_handler($p, 'onStart', ''));
var_dump(xml_parse($p, '<a/>', true));

// ---------------- weak mode coerces scalars to method names ----------------
"#,
        r#"TypeError: xml_set_element_handler(): Argument #2 ($start_handler) must be of type callable|string|null
TypeError: xml_set_processing_instruction_handler(): Argument #2 ($handler) must be of type callable|string|null
TypeError: xml_set_element_handler(): Argument #2 ($start_handler) must be of type callable|string|null
TypeError: xml_set_processing_instruction_handler(): Argument #2 ($handler) must be of type callable|string|null
TypeError: xml_set_element_handler(): Argument #2 ($start_handler) must be of type callable|string|null
TypeError: xml_set_processing_instruction_handler(): Argument #2 ($handler) must be of type callable|string|null
TypeError: xml_set_element_handler(): Argument #2 ($start_handler) must be of type callable|string|null
TypeError: xml_set_processing_instruction_handler(): Argument #2 ($handler) must be of type callable|string|null
TypeError: xml_set_element_handler(): Argument #2 ($start_handler) must be of type callable|string|null
TypeError: xml_set_processing_instruction_handler(): Argument #2 ($handler) must be of type callable|string|null

Deprecated: Function xml_set_object() is deprecated since 8.4, provide a proper method callable to xml_set_*_handler() functions in /case.php on line 19
TypeError: xml_set_object(): Argument #2 ($object) must be of type object, true given
TypeError: xml_set_element_handler(): Argument #1 ($parser) must be of type XMLParser, stdClass given

Deprecated: xml_set_element_handler(): Passing non-callable strings is deprecated since 8.4 in /case.php on line 31
ValueError: xml_set_element_handler(): Argument #2 ($start_handler) an object must be set via xml_set_object() to be able to lookup method

Deprecated: Function xml_set_object() is deprecated since 8.4, provide a proper method callable to xml_set_*_handler() functions in /case.php on line 35

Deprecated: xml_set_element_handler(): Passing non-callable strings is deprecated since 8.4 in /case.php on line 37
ValueError: xml_set_element_handler(): Argument #2 ($start_handler) method stdClass::no_such_method() does not exist

Deprecated: Function xml_set_object() is deprecated since 8.4, provide a proper method callable to xml_set_*_handler() functions in /case.php on line 51

Deprecated: xml_set_element_handler(): Passing non-callable strings is deprecated since 8.4 in /case.php on line 52
bool(true)
start A
int(1)
"#.as_bytes(),
        0,
    );
}
