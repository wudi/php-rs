#[cfg(feature = "ext-libxml")]
#[test]
fn entity_loader() {
    super::assert_php(
        r#"<?php
var_dump(libxml_disable_entity_loader());
var_dump(libxml_disable_entity_loader(false));
var_dump(libxml_get_external_entity_loader());

function loader($public, $system, $context)
{
    return null;
}

var_dump(libxml_set_external_entity_loader('loader'));
var_dump(libxml_get_external_entity_loader());
var_dump(libxml_set_external_entity_loader(null));
var_dump(libxml_get_external_entity_loader());

try {
    libxml_set_external_entity_loader(1);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    libxml_set_external_entity_loader('nope');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

try {
    libxml_set_streams_context('x');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
$f = fopen('php://memory', 'r');
try {
    libxml_set_streams_context($f);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
$c = stream_context_create();
var_dump(libxml_set_streams_context($c));
var_dump(libxml_set_streams_context($c));
"#,
        r#"
Deprecated: Function libxml_disable_entity_loader() is deprecated since 8.0, as external entity loading is disabled by default in /case.php on line 2
bool(false)

Deprecated: Function libxml_disable_entity_loader() is deprecated since 8.0, as external entity loading is disabled by default in /case.php on line 3
bool(true)
NULL
bool(true)
string(6) "loader"
bool(true)
NULL
TypeError: libxml_set_external_entity_loader(): Argument #1 ($resolver_function) must be a valid callback or null, no array or string given
TypeError: libxml_set_external_entity_loader(): Argument #1 ($resolver_function) must be a valid callback or null, function "nope" not found or invalid function name
TypeError: libxml_set_streams_context(): Argument #1 ($context) must be of type resource, string given
TypeError: libxml_set_streams_context(): supplied resource is not a valid Stream-Context resource
NULL
NULL
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-libxml"))]
#[test]
fn errors() {
    let (count, last_error) = if super::libxml_2_15() {
        (
            r#"int(1)
"#,
            r#"int(76)
"#,
        )
    } else {
        (
            r#"int(2)
"#,
            r#"string(11) "LibXMLError"
int(3)
int(77)
int(11)
string(38) "Premature end of data in tag a line 1
"
string(0) ""
int(1)
int(77)
"#,
        )
    };
    super::assert_php(
        r#"<?php
// libxml_use_internal_errors() routes every parse path into the error list
var_dump(libxml_use_internal_errors());
var_dump(libxml_use_internal_errors(true));
var_dump(libxml_use_internal_errors());

$d = new DOMDocument;
var_dump($d->loadXML('<a><b></a>'));
$errors = libxml_get_errors();
var_dump(count($errors));
foreach ($errors as $e) {
    var_dump(get_class($e));
    var_dump($e->level, $e->code, $e->column, $e->message, $e->file, $e->line);
}
var_dump(libxml_get_last_error()->code);
libxml_clear_errors();
var_dump(libxml_get_errors());
var_dump(libxml_get_last_error());

// ext/xml and XMLReader share the same list
$p = xml_parser_create();
var_dump(xml_parse($p, '<a><b></a>', true));
var_dump(count(libxml_get_errors()));
libxml_clear_errors();

$r = new XMLReader;
var_dump($r->XML('<a><b></a>'));
while ($r->read()) {
}
var_dump(count(libxml_get_errors()));
libxml_clear_errors();

// schema validation errors land there too
$d2 = new DOMDocument;
$d2->loadXML('<a/>');
$schema = '<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="b"/></xs:schema>';
var_dump($d2->schemaValidateSource($schema));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->message);
}

var_dump(libxml_use_internal_errors(false));
var_dump(libxml_get_errors());
"#,
        [
            r#"bool(false)
bool(false)
bool(true)
bool(false)
"#,
            count,
            r#"string(11) "LibXMLError"
int(3)
int(76)
int(11)
string(48) "Opening and ending tag mismatch: b line 1 and a
"
string(0) ""
int(1)
"#,
            last_error,
            r#"array(0) {
}
bool(false)
int(0)
int(1)
bool(true)
int(1)
bool(false)
int(2)
int(1845)
string(79) "Element 'a': No matching global declaration available for the validation root.
"
bool(true)
array(0) {
}
"#,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-libxml"))]
#[test]
fn no_internal_errors() {
    let (extra_warning, code, message) = if super::libxml_2_15() {
        (
            r#""#,
            r#"  int(76)
"#,
            r#"  string(48) "Opening and ending tag mismatch: b line 1 and a
"#,
        )
    } else {
        (
            r#"
Warning: DOMDocument::loadXML(): Premature end of data in tag a line 1 in Entity, line: 1 in /case.php on line 4
"#,
            r#"  int(77)
"#,
            r#"  string(38) "Premature end of data in tag a line 1
"#,
        )
    };
    super::assert_php(
        r#"<?php
// internal errors OFF: warnings still go to output exactly as before
$d = new DOMDocument;
var_dump($d->loadXML('<a><b></a>'));
var_dump(libxml_get_errors());
var_dump(libxml_get_last_error());

// LibXMLError has no constants of its own
$r = new ReflectionClass('LibXMLError');
var_dump($r->getConstants());
var_dump(get_class_vars('LibXMLError'));
var_dump(LIBXML_ERR_NONE, LIBXML_ERR_WARNING, LIBXML_ERR_ERROR, LIBXML_ERR_FATAL);
$e = new LibXMLError;
var_dump($e);
"#,
        [
            r#"
Warning: DOMDocument::loadXML(): Opening and ending tag mismatch: b line 1 and a in Entity, line: 1 in /case.php on line 4
"#,
            extra_warning,
            r#"bool(false)
array(0) {
}
object(LibXMLError)#2 (6) {
  ["level"]=>
  int(3)
  ["code"]=>
"#,
            code,
            r#"  ["column"]=>
  int(11)
  ["message"]=>
"#,
            message,
            r#""
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(1)
}
array(0) {
}
array(6) {
  ["level"]=>
  NULL
  ["code"]=>
  NULL
  ["column"]=>
  NULL
  ["message"]=>
  NULL
  ["file"]=>
  NULL
  ["line"]=>
  NULL
}
int(0)
int(1)
int(2)
int(3)
object(LibXMLError)#3 (0) {
  ["level"]=>
  uninitialized(int)
  ["code"]=>
  uninitialized(int)
  ["column"]=>
  uninitialized(int)
  ["message"]=>
  uninitialized(string)
  ["file"]=>
  uninitialized(string)
  ["line"]=>
  uninitialized(int)
}
"#,
        ].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-libxml")]
#[test]
fn registration() {
    let version = crate::builtins::xml::libxml_version();
    let dotted = format!(
        "{}.{}.{}",
        version / 10000,
        version / 100 % 100,
        version % 100
    );
    let len = dotted.len();
    super::assert_php(
        r#"<?php
var_dump(extension_loaded('libxml'));
var_dump(extension_loaded('LIBXML'));
var_dump(phpversion('libxml'));
var_dump(get_extension_funcs('libxml'));
$r = new ReflectionExtension('libxml');
var_dump($r->getName());
var_dump($r->getVersion());
var_dump(LIBXML_VERSION, LIBXML_DOTTED_VERSION, LIBXML_LOADED_VERSION);
var_dump(in_array('libxml', get_loaded_extensions(), true));
"#,
        format!(
            r#"bool(true)
bool(true)
string(10) "8.5.14-dev"
array(8) {{
  [0]=>
  string(26) "libxml_set_streams_context"
  [1]=>
  string(26) "libxml_use_internal_errors"
  [2]=>
  string(21) "libxml_get_last_error"
  [3]=>
  string(17) "libxml_get_errors"
  [4]=>
  string(19) "libxml_clear_errors"
  [5]=>
  string(28) "libxml_disable_entity_loader"
  [6]=>
  string(33) "libxml_set_external_entity_loader"
  [7]=>
  string(33) "libxml_get_external_entity_loader"
}}
string(6) "libxml"
string(10) "8.5.14-dev"
int({version})
string({len}) "{dotted}"
string(5) "{version}"
bool(true)
"#
        )
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-libxml", feature = "ext-simplexml"))]
#[test]
fn registry_reentrant_loader() {
    super::assert_php(
        r#"<?php
// requires: libxml SimpleXML
// A loader may reenter the XML parser before the outer parse has returned.
// Each parse owns its saved generic-error state; the outer scope is restored.
libxml_set_external_entity_loader(function ($public, $system, $context) {
    $nested = simplexml_load_string('<inner>resolved</inner>');
    $stream = fopen('php://memory', 'r+');
    fwrite($stream, (string) $nested);
    rewind($stream);
    return $stream;
});
$outer = simplexml_load_string(
    '<!DOCTYPE r [<!ENTITY ext SYSTEM "urn:extension-fixture">]><r>&ext;</r>',
    'SimpleXMLElement',
    LIBXML_NOENT
);
echo (string) $outer, "\n";
libxml_set_external_entity_loader(null);
libxml_use_internal_errors(true);
var_dump(simplexml_load_string('<broken>'));
echo count(libxml_get_errors()) > 0 ? "errors captured\n" : "missing errors\n";
libxml_clear_errors();
var_dump(libxml_get_errors());
"#,
        b"resolved\nbool(false)\nerrors captured\narray(0) {\n}\n",
        0,
    );
}

#[cfg(all(feature = "ext-libxml", feature = "ext-simplexml"))]
#[test]
fn xsl_errors() {
    super::assert_php(
        r#"<?php
libxml_use_internal_errors(true);
$xp = new XSLTProcessor;
var_dump($xp->importStylesheet(new SimpleXMLElement('<a/>')));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->column, $e->message, $e->file, $e->line);
}
libxml_clear_errors();

// SimpleXML xpath errors go through the same list
$s = simplexml_load_string('<a/>');
var_dump($s->xpath('//['));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->message);
}
"#,
        r#"bool(false)
int(2)
int(1)
int(0)
string(28) "compilation error: element a"
string(0) ""
int(0)
int(2)
int(1)
int(0)
string(57) "xsltParseStylesheetProcess : document is not a stylesheet"
string(0) ""
int(0)
bool(false)
int(2)
int(1207)
string(19) "Invalid expression
"
"#
        .as_bytes(),
        0,
    );
}
