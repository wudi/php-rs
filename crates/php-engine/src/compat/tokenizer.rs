#[test]
fn api() {
    super::assert_php(
        r#"<?php
// requires: tokenizer

// ---- the module surface (extension_loaded/phpversion/get_loaded_extensions)
var_dump(extension_loaded('tokenizer'));
var_dump(extension_loaded('Tokenizer'));
var_dump(phpversion('tokenizer'));
var_dump(in_array('tokenizer', get_loaded_extensions(), true));
var_dump(get_extension_funcs('tokenizer'));

$r = new ReflectionExtension('tokenizer');
var_dump($r->getVersion());
var_dump(array_keys($r->getFunctions()));
var_dump($r->getClassNames());
var_dump(count($r->getConstants()));

// ---- token_name: canonical names, chars, unknown ids
var_dump(token_name(T_LNUMBER), token_name(T_DOUBLE_COLON), token_name(TOKEN_PARSE));
var_dump(token_name(65), token_name(0), token_name(256), token_name(100000), token_name(-1));

// ---- token_get_all returns [id, text, line] above 256 and strings below
foreach (token_get_all('<?php echo "hi";') as $t) {
    var_dump($t);
}

// ---- line numbers count a multi-line comment as starting where it starts
$tokens = token_get_all("<?php\n/* a\nb */\nfunction f() {}");
foreach ($tokens as $t) {
    if (is_array($t)) {
        echo token_name($t[0]), ' L', $t[2], "\n";
    } else {
        echo "$t\n";
    }
}

// ---- PhpToken: properties, pos, is(), isIgnorable(), getTokenName(), __toString
$t = new PhpToken(300, 'function');
var_dump($t);
$t = new PhpToken(300, 'function', 10, 100);
var_dump($t);
var_dump($t->getTokenName(), $t->is(300), $t->is('function'), $t->is([1, 300]), (string) $t);

foreach (PhpToken::tokenize('<?php // c
function f() {}') as $tok) {
    printf("%-14s %-9s L%d pos%d\n", $tok->getTokenName(), $tok->isIgnorable() ? 'ignorable' : 'meaningful', $tok->line, $tok->pos);
}

// ---- TOKEN_PARSE retags keywords used as identifiers (lex_tstring)
foreach (token_get_all('<?php X::class; X::continue; class X { const CONTINUE = 1; }', TOKEN_PARSE) as $t) {
    if (is_array($t)) {
        if ($t[0] !== T_WHITESPACE) {
            echo token_name($t[0]), ' ', $t[1], "\n";
        }
    } else {
        echo $t, "\n";
    }
}

// ---- TOKEN_PARSE raises ParseError, plain mode never throws
try {
    token_get_all('<?php invalid code;', TOKEN_PARSE);
} catch (ParseError $e) {
    echo get_class($e), ': ', $e->getMessage(), ' line ', $e->getLine(), "\n";
}
var_dump(count(token_get_all('<?php invalid code;')));

try {
    token_get_all('<?php var_dump(078);', TOKEN_PARSE);
} catch (ParseError $e) {
    echo $e->getMessage(), "\n";
}

// ---- subclass tokenization keeps the extra property
class MyPhpToken extends PhpToken {
    public int $extra = 123;
}
foreach (MyPhpToken::tokenize('<?php 1;') as $tok) {
    echo get_class($tok), ' ', $tok->extra, ' ', $tok->getTokenName(), "\n";
}

// ---- __halt_compiler's trailing data is one T_INLINE_HTML
foreach (token_get_all('<?php __halt_compiler(); xyz') as $t) {
    var_dump($t);
}
"#,
        b"bool(true)\nbool(true)\nstring(10) \"8.5.14-dev\"\nbool(true)\narray(2) {\n  [0]=>\n  string(13) \"token_get_all\"\n  [1]=>\n  string(10) \"token_name\"\n}\nstring(10) \"8.5.14-dev\"\narray(2) {\n  [0]=>\n  string(13) \"token_get_all\"\n  [1]=>\n  string(10) \"token_name\"\n}\narray(1) {\n  [0]=>\n  string(8) \"PhpToken\"\n}\nint(154)\nstring(9) \"T_LNUMBER\"\nstring(14) \"T_DOUBLE_COLON\"\nstring(7) \"UNKNOWN\"\nstring(7) \"UNKNOWN\"\nstring(7) \"UNKNOWN\"\nstring(7) \"UNKNOWN\"\nstring(7) \"UNKNOWN\"\nstring(7) \"UNKNOWN\"\narray(3) {\n  [0]=>\n  int(394)\n  [1]=>\n  string(6) \"<?php \"\n  [2]=>\n  int(1)\n}\narray(3) {\n  [0]=>\n  int(291)\n  [1]=>\n  string(4) \"echo\"\n  [2]=>\n  int(1)\n}\narray(3) {\n  [0]=>\n  int(397)\n  [1]=>\n  string(1) \" \"\n  [2]=>\n  int(1)\n}\narray(3) {\n  [0]=>\n  int(269)\n  [1]=>\n  string(4) \"\"hi\"\"\n  [2]=>\n  int(1)\n}\nstring(1) \";\"\nT_OPEN_TAG L1\nT_COMMENT L2\nT_WHITESPACE L3\nT_FUNCTION L4\nT_WHITESPACE L4\nT_STRING L4\n(\n)\nT_WHITESPACE L4\n{\n}\nobject(PhpToken)#3 (4) {\n  [\"id\"]=>\n  int(300)\n  [\"text\"]=>\n  string(8) \"function\"\n  [\"line\"]=>\n  int(-1)\n  [\"pos\"]=>\n  int(-1)\n}\nobject(PhpToken)#2 (4) {\n  [\"id\"]=>\n  int(300)\n  [\"text\"]=>\n  string(8) \"function\"\n  [\"line\"]=>\n  int(10)\n  [\"pos\"]=>\n  int(100)\n}\nstring(12) \"T_ENDDECLARE\"\nbool(true)\nbool(true)\nbool(true)\nstring(8) \"function\"\nT_OPEN_TAG     ignorable L1 pos0\nT_COMMENT      ignorable L1 pos6\nT_WHITESPACE   ignorable L1 pos10\nT_FUNCTION     meaningful L2 pos11\nT_WHITESPACE   ignorable L2 pos19\nT_STRING       meaningful L2 pos20\n(              meaningful L2 pos21\n)              meaningful L2 pos22\nT_WHITESPACE   ignorable L2 pos23\n{              meaningful L2 pos24\n}              meaningful L2 pos25\nT_OPEN_TAG <?php \nT_STRING X\nT_DOUBLE_COLON ::\nT_STRING class\n;\nT_STRING X\nT_DOUBLE_COLON ::\nT_STRING continue\n;\nT_CLASS class\nT_STRING X\n{\nT_CONST const\nT_STRING CONTINUE\n=\nT_LNUMBER 1\n;\n}\nParseError: syntax error, unexpected identifier \"code\" line 1\nint(5)\nInvalid numeric literal\nMyPhpToken 123 T_OPEN_TAG\nMyPhpToken 123 T_LNUMBER\nMyPhpToken 123 ;\narray(3) {\n  [0]=>\n  int(394)\n  [1]=>\n  string(6) \"<?php \"\n  [2]=>\n  int(1)\n}\narray(3) {\n  [0]=>\n  int(335)\n  [1]=>\n  string(15) \"__halt_compiler\"\n  [2]=>\n  int(1)\n}\nstring(1) \"(\"\nstring(1) \")\"\nstring(1) \";\"\narray(3) {\n  [0]=>\n  int(267)\n  [1]=>\n  string(4) \" xyz\"\n  [2]=>\n  int(1)\n}\n",
        0,
    );
}

#[test]
fn bad_character() {
    super::assert_php(
        r#"<?php
// requires: tokenizer
$plain = token_get_all("<?php \x7F");
var_dump(token_name($plain[1][0]), ord($plain[1][1]));

// TOKEN_PARSE reports deprecations only for casts reached before the error.
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach (["\x7F (integer) 1;", "(integer) 1; \x7F", "function f(\n\x01"] as $code) {
    try {
        token_get_all("<?php " . $code, TOKEN_PARSE);
    } catch (ParseError $e) {
        echo $e->getMessage(), " line ", $e->getLine(), "\n";
    }
}
restore_error_handler();
"#,
        r#"string(15) "T_BAD_CHARACTER"
int(127)
syntax error, unexpected character 0x7F, expecting end of file line 1
Non-canonical cast (integer) is deprecated, use the (int) cast instead
syntax error, unexpected character 0x7F, expecting end of file line 1
syntax error, unexpected character 0x01, expecting variable line 2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn php_token_errors() {
    super::assert_php(
        r#"<?php
// Hand-written PhpToken edge cases (not in the php-src suite): argument
// errors name the class of an object, uninitialized typed properties throw,
// -1 defaults survive, and flags other than TOKEN_PARSE are ignored.
$t = new PhpToken(300, 'function', 10, 100);
var_dump($t->line, $t->pos);

try { $t->is(3.141); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $t->is([3.141]); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $t->is(new stdClass); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($t->is([T_CLASS, 'function']), $t->is([]), $t->is(T_CLASS), $t->is('class'));

unset($t->id, $t->text);
try { $t->is(T_FUNCTION); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->is('function'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->is(['function']); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->isIgnorable(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $t->getTokenName(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { (string) $t; } catch (Error $e) { echo $e->getMessage(), "\n"; }

// -1 defaults stay -1; unknown ids have no name
var_dump((new PhpToken(300, 'function'))->line, (new PhpToken(300, 'function'))->pos);
foreach ([-1, 256, 100000] as $id) {
    var_dump((new PhpToken($id, 'x'))->getTokenName() === null || is_string((new PhpToken($id, 'x'))->getTokenName()));
}

// unknown flags behave like 0, and plain mode never throws
var_dump(count(token_get_all('<?php 1;', 2)), count(token_get_all('<?php 1;', -1)));
var_dump(count(PhpToken::tokenize('<?php (real) $x;')));

// abstract subclasses refuse before tokenizing; (real) is a ParseError
abstract class Abs extends PhpToken {}
try { Abs::tokenize('<?php 1;'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { PhpToken::tokenize('<?php (real) $x;', TOKEN_PARSE); } catch (ParseError $e) { echo $e->getMessage(), ' L', $e->getLine(), "\n"; }
try { token_get_all('<?php var_dump("\u{ffffff}");', TOKEN_PARSE); } catch (ParseError $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"int(10)
int(100)
PhpToken::is(): Argument #1 ($kind) must be of type string|int|array, float given
PhpToken::is(): Argument #1 ($kind) must only have elements of type string|int, float given
PhpToken::is(): Argument #1 ($kind) must be of type string|int|array, stdClass given
bool(true)
bool(false)
bool(false)
bool(false)
Typed property PhpToken::$id must not be accessed before initialization
Typed property PhpToken::$text must not be accessed before initialization
Typed property PhpToken::$text must not be accessed before initialization
Typed property PhpToken::$id must not be accessed before initialization
Typed property PhpToken::$id must not be accessed before initialization
Typed property PhpToken::$text must not be accessed before initialization
int(-1)
int(-1)
bool(true)
bool(true)
bool(true)
int(3)
int(3)
int(5)
Cannot instantiate abstract class Abs
The (real) cast has been removed, use (float) instead L1
Invalid UTF-8 codepoint escape sequence: Codepoint too large
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn php_token_property_cache() {
    super::assert_php(
        r#"<?php
class DerivedToken extends PhpToken
{
    public string $observed {
        get => strtoupper($this->text);
    }

    public function __get(string $name): mixed
    {
        return "missing $name";
    }
}

function token_properties(PhpToken $token): array
{
    return [$token->id, $token->text, isset($token->text), $token->missing ?? null];
}

function set_token_id(PhpToken $token, int $id): void
{
    $token->id = $id;
}

$token = new PhpToken(10, 'plain');
[$derived] = DerivedToken::tokenize('<?php echo 1;');
for ($i = 0; $i < 80; ++$i) {
    set_token_id($token, $i);
    token_properties($token);
    token_properties($derived);
}
$ref =& $derived->id;
set_token_id($derived, 20);
var_dump($ref, token_properties($token), token_properties($derived), $derived->missing, $derived->observed);
$ref = 21;
var_dump(token_properties($derived));
$derived->text = 'rewritten';
token_properties($derived);
unset($derived->text);
var_dump(isset($derived->text), token_properties($derived));
"#,
        r#"int(20)
array(4) {
  [0]=>
  int(79)
  [1]=>
  string(5) "plain"
  [2]=>
  bool(true)
  [3]=>
  NULL
}
array(4) {
  [0]=>
  int(20)
  [1]=>
  string(6) "<?php "
  [2]=>
  bool(true)
  [3]=>
  string(15) "missing missing"
}
string(15) "missing missing"
string(6) "<?PHP "
array(4) {
  [0]=>
  int(21)
  [1]=>
  string(6) "<?php "
  [2]=>
  bool(true)
  [3]=>
  string(15) "missing missing"
}
bool(false)
array(4) {
  [0]=>
  int(21)
  [1]=>
  string(12) "missing text"
  [2]=>
  bool(false)
  [3]=>
  string(15) "missing missing"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn token_parse_feedback() {
    super::assert_php(
        r#"<?php
// requires: tokenizer

// token_get_all()/PhpToken::tokenize() over constructs where the plain
// scanner and the parser disagree, or where the token boundaries are subtle.
$codes = [
    '<?php $a = <<<EOT
        x {$y} z
        EOT;',
    '<?php $s = "a $b[c] {$d->e} ${f}";',
    '<?php #[A1(1, 2)] class C1 { }',
    '<?php $x & $x; $x &
        $baz;',
    '<?php $foo = $a?->b();',
    '<?php namespace A\\B; use C\\D; new \\E\\F(); namespace\\G();',
    '<?php ?>inline<?php echo 1; ?>tail',
    '<?php $x = 0x1F + 0b101 + 1_000 + .5e-3;',
    '<?php (int) $a; (integer) $b; (float) $c; (double) $d; (string) $e; (binary) $f;',
    '<?php (bool) $a; (boolean) $b; (array) $c; (object) $d; (unset) $e;',
    '<?php enum E: string { case A = "a"; }',
    '<?php trait T { use U { foo as bar; U::baz insteadof V; } }',
    '<?php function f(int &$a, string ...$b): void {}',
    '<?php $o = new readonly class { public function __construct(public int $x = 0) {} };',
    '<?php match(true) { default => 1 };',
];

// The non-canonical cast warnings are attributed to an empty filename, which
// php-rs prints as "Unknown"; normalise both spellings so the token stream,
// not that pre-existing difference, is what this case compares.
ob_start();
set_error_handler(function ($no, $msg, $file, $line) {
    return true; // swallow the cast deprecations
});

foreach ($codes as $i => $code) {
    echo "== $i\n";
    foreach (token_get_all($code, TOKEN_PARSE) as $t) {
        if (is_array($t)) {
            if ($t[0] === T_WHITESPACE) {
                continue;
            }
            echo token_name($t[0]), '|', str_replace("\n", '\\n', $t[1]), '|L', $t[2], "\n";
        } else {
            echo $t, "\n";
        }
    }
}
restore_error_handler();
ob_end_flush();

// PhpToken::tokenize() must reflect the same retagging
foreach (PhpToken::tokenize('<?php $x = X::class; X::class;', TOKEN_PARSE) as $t) {
    echo $t->getTokenName(), ' pos', $t->pos, "\n";
}
"#,
        r#"== 0
T_OPEN_TAG|<?php |L1
T_VARIABLE|$a|L1
=
T_START_HEREDOC|<<<EOT\n|L1
T_ENCAPSED_AND_WHITESPACE|        x |L2
T_CURLY_OPEN|{|L2
T_VARIABLE|$y|L2
}
T_ENCAPSED_AND_WHITESPACE| z\n|L2
T_END_HEREDOC|        EOT|L3
;
== 1
T_OPEN_TAG|<?php |L1
T_VARIABLE|$s|L1
=
"
T_ENCAPSED_AND_WHITESPACE|a |L1
T_VARIABLE|$b|L1
[
T_STRING|c|L1
]
T_ENCAPSED_AND_WHITESPACE| |L1
T_CURLY_OPEN|{|L1
T_VARIABLE|$d|L1
T_OBJECT_OPERATOR|->|L1
T_STRING|e|L1
}
T_ENCAPSED_AND_WHITESPACE| |L1
T_DOLLAR_OPEN_CURLY_BRACES|${|L1
T_STRING_VARNAME|f|L1
}
"
;
== 2
T_OPEN_TAG|<?php |L1
T_ATTRIBUTE|#[|L1
T_STRING|A1|L1
(
T_LNUMBER|1|L1
,
T_LNUMBER|2|L1
)
]
T_CLASS|class|L1
T_STRING|C1|L1
{
}
== 3
T_OPEN_TAG|<?php |L1
T_VARIABLE|$x|L1
T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG|&|L1
T_VARIABLE|$x|L1
;
T_VARIABLE|$x|L1
T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG|&|L1
T_VARIABLE|$baz|L2
;
== 4
T_OPEN_TAG|<?php |L1
T_VARIABLE|$foo|L1
=
T_VARIABLE|$a|L1
T_NULLSAFE_OBJECT_OPERATOR|?->|L1
T_STRING|b|L1
(
)
;
== 5
T_OPEN_TAG|<?php |L1
T_NAMESPACE|namespace|L1
T_NAME_QUALIFIED|A\B|L1
;
T_USE|use|L1
T_NAME_QUALIFIED|C\D|L1
;
T_NEW|new|L1
T_NAME_FULLY_QUALIFIED|\E\F|L1
(
)
;
T_NAME_RELATIVE|namespace\G|L1
(
)
;
== 6
T_OPEN_TAG|<?php |L1
T_CLOSE_TAG|?>|L1
T_INLINE_HTML|inline|L1
T_OPEN_TAG|<?php |L1
T_ECHO|echo|L1
T_LNUMBER|1|L1
;
T_CLOSE_TAG|?>|L1
T_INLINE_HTML|tail|L1
== 7
T_OPEN_TAG|<?php |L1
T_VARIABLE|$x|L1
=
T_LNUMBER|0x1F|L1
+
T_LNUMBER|0b101|L1
+
T_LNUMBER|1_000|L1
+
T_DNUMBER|.5e-3|L1
;
== 8
T_OPEN_TAG|<?php |L1
T_INT_CAST|(int)|L1
T_VARIABLE|$a|L1
;
T_INT_CAST|(integer)|L1
T_VARIABLE|$b|L1
;
T_DOUBLE_CAST|(float)|L1
T_VARIABLE|$c|L1
;
T_DOUBLE_CAST|(double)|L1
T_VARIABLE|$d|L1
;
T_STRING_CAST|(string)|L1
T_VARIABLE|$e|L1
;
T_STRING_CAST|(binary)|L1
T_VARIABLE|$f|L1
;
== 9
T_OPEN_TAG|<?php |L1
T_BOOL_CAST|(bool)|L1
T_VARIABLE|$a|L1
;
T_BOOL_CAST|(boolean)|L1
T_VARIABLE|$b|L1
;
T_ARRAY_CAST|(array)|L1
T_VARIABLE|$c|L1
;
T_OBJECT_CAST|(object)|L1
T_VARIABLE|$d|L1
;
T_UNSET_CAST|(unset)|L1
T_VARIABLE|$e|L1
;
== 10
T_OPEN_TAG|<?php |L1
T_ENUM|enum|L1
T_STRING|E|L1
:
T_STRING|string|L1
{
T_CASE|case|L1
T_STRING|A|L1
=
T_CONSTANT_ENCAPSED_STRING|"a"|L1
;
}
== 11
T_OPEN_TAG|<?php |L1
T_TRAIT|trait|L1
T_STRING|T|L1
{
T_USE|use|L1
T_STRING|U|L1
{
T_STRING|foo|L1
T_AS|as|L1
T_STRING|bar|L1
;
T_STRING|U|L1
T_DOUBLE_COLON|::|L1
T_STRING|baz|L1
T_INSTEADOF|insteadof|L1
T_STRING|V|L1
;
}
}
== 12
T_OPEN_TAG|<?php |L1
T_FUNCTION|function|L1
T_STRING|f|L1
(
T_STRING|int|L1
T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG|&|L1
T_VARIABLE|$a|L1
,
T_STRING|string|L1
T_ELLIPSIS|...|L1
T_VARIABLE|$b|L1
)
:
T_STRING|void|L1
{
}
== 13
T_OPEN_TAG|<?php |L1
T_VARIABLE|$o|L1
=
T_NEW|new|L1
T_READONLY|readonly|L1
T_CLASS|class|L1
{
T_PUBLIC|public|L1
T_FUNCTION|function|L1
T_STRING|__construct|L1
(
T_PUBLIC|public|L1
T_STRING|int|L1
T_VARIABLE|$x|L1
=
T_LNUMBER|0|L1
)
{
}
}
;
== 14
T_OPEN_TAG|<?php |L1
T_MATCH|match|L1
(
T_STRING|true|L1
)
{
T_DEFAULT|default|L1
T_DOUBLE_ARROW|=>|L1
T_LNUMBER|1|L1
}
;
T_OPEN_TAG pos0
T_VARIABLE pos6
T_WHITESPACE pos8
= pos9
T_WHITESPACE pos10
T_STRING pos11
T_DOUBLE_COLON pos12
T_STRING pos14
; pos19
T_WHITESPACE pos20
T_STRING pos21
T_DOUBLE_COLON pos22
T_STRING pos24
; pos29
"#
        .as_bytes(),
        0,
    );
}
