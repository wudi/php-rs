#[test]
fn basic() {
    super::assert_php(
        super::shared::PCRE_BASIC,
        b"hello php\nH*ll*\na-b-c\nArray\n(\n    [0] => a\n    [1] => b \n    [2] => c\n)\nnum|no\n",
        0,
    );
}

#[test]
fn callbacks_split() {
    super::assert_php(
        r#"<?php
// preg_replace_callback: match arrays, flags, named groups, return coercion
echo preg_replace_callback('/(?<w>\w)(\d)?/', function ($m) { return implode(',', array_keys($m)) . '=' . implode(',', $m) . ';'; }, "a1b"), "\n";
var_dump(preg_replace_callback('/(\w)(\d)?/', function ($m) { var_dump($m); return 'x'; }, "a1b", -1, $c, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL), $c);
var_dump(preg_replace_callback('/\d/', fn($m) => $m[0] * 2, "a1b2c3"));
var_dump(preg_replace_callback('/\d/', fn($m) => null, "a1b2"));
var_dump(preg_replace_callback('/\d/', fn($m) => 1.5, "a1"));
var_dump(preg_replace_callback('/\d/', fn($m) => [], "a1"));
var_dump(preg_replace_callback('/\d/', fn($m) => true, "a1", 1));
var_dump(preg_replace_callback('/\d/', 'strtoupper', "a1"));
var_dump(preg_replace_callback('/[a-z]/', fn($m) => strtoupper($m[0]), ['x' => 'ab', 'cd'], 3, $c), $c);
var_dump(preg_replace_callback(['/a/', '/b/'], fn($m) => $m[0] === 'a' ? 'b' : 'c', 'ab', -1, $c), $c);
var_dump(preg_replace_callback('/(/', fn($m) => 'x', 'ab'));
var_dump(preg_replace_callback('/a/', fn($m) => 'x', 'ab', 0));

class Up { public function __invoke($m) { return strtoupper($m[0]); } static function low($m) { return strtolower($m[0]); } }
var_dump(preg_replace_callback('/\w+/', new Up, 'hello world'));
var_dump(preg_replace_callback('/\w+/', ['Up', 'low'], 'HELLO World'));
var_dump(preg_replace_callback('/\w+/', 'Up::low', 'HELLO'));
class S { function __toString(): string { return 'str'; } }
var_dump(preg_replace_callback('/\w+/', fn($m) => new S, 'a b'));

try {
    preg_replace_callback('/\w/', function ($m) { throw new RuntimeException("stop at " . $m[0]); }, 'ab');
} catch (RuntimeException $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try { preg_replace_callback('/a/', 'no_such_fn', 'a'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// preg_replace_callback_array
var_dump(preg_replace_callback_array([
    '/\d+/' => fn($m) => '<' . $m[0] . '>',
    '/[aeiou]/' => fn($m) => strtoupper($m[0]),
], 'abc 123 def 45', -1, $c), $c);
var_dump(preg_replace_callback_array(['/a/' => fn($m) => 'b', '/b/' => fn($m) => 'c'], ['k' => 'a', 'ab'], 1, $c), $c);
var_dump(preg_replace_callback_array(['/(/' => fn($m) => 'b'], 'a'));
try { preg_replace_callback_array([1 => fn($m) => 'b'], 'a'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { preg_replace_callback_array(['/a/' => 'nope'], 'a'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(preg_replace_callback_array(['/(a)(b)?/' => function ($m) { var_dump($m); return ''; }], 'a', -1, $c, PREG_UNMATCHED_AS_NULL));

// preg_split
var_dump(preg_split('/[\s,]+/', "hypertext language, programming"));
var_dump(preg_split('//', 'string', -1, PREG_SPLIT_NO_EMPTY));
var_dump(preg_split('//u', 'äbc', -1, PREG_SPLIT_NO_EMPTY | PREG_SPLIT_OFFSET_CAPTURE));
var_dump(preg_split('/ /', 'hypertext language programming', -1, PREG_SPLIT_OFFSET_CAPTURE));
var_dump(preg_split('/(-)/', 'a-b-c', -1, PREG_SPLIT_DELIM_CAPTURE));
var_dump(preg_split('/(-)(x)?/', 'a-b-xc', -1, PREG_SPLIT_DELIM_CAPTURE));
var_dump(preg_split('/(-)(x)?/', 'a-b-xc', -1, PREG_SPLIT_DELIM_CAPTURE | PREG_SPLIT_NO_EMPTY | PREG_SPLIT_OFFSET_CAPTURE));
var_dump(preg_split('/,/', 'a,b,c,d', 2));
var_dump(preg_split('/,/', 'a,b,c,d', 1));
var_dump(preg_split('/,/', 'a,b,c,d', 0));
var_dump(preg_split('/,/', 'a,b,c,d', -3));
var_dump(preg_split('/,/', ',a,,b,', -1, PREG_SPLIT_NO_EMPTY));
var_dump(preg_split('/,/', ',a,,b,', 3, PREG_SPLIT_NO_EMPTY));
var_dump(preg_split('/x*/', 'axbc', 3));
var_dump(preg_split('/\d/', ''));
var_dump(preg_split('/\d/', '', -1, PREG_SPLIT_NO_EMPTY));
var_dump(preg_split('/(/', 'abc'));
var_dump(preg_split('/./u', "a\xff"), preg_last_error_msg());

// backtrack / recursion limits
ini_set('pcre.backtrack_limit', '100');
var_dump(preg_match('/(a+)+b/', str_repeat('a', 30) . 'c'));
var_dump(preg_last_error(), preg_last_error_msg());
var_dump(preg_replace('/(a+)+b/', '', str_repeat('a', 30) . 'c'));
var_dump(preg_last_error_msg());
var_dump(preg_split('/(a+)+b/', str_repeat('a', 30) . 'c'));
ini_set('pcre.backtrack_limit', '1000000');
var_dump(preg_match('/a/', 'a'), preg_last_error_msg());
var_dump(PREG_PATTERN_ORDER, PREG_SET_ORDER, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, PREG_SPLIT_NO_EMPTY,
    PREG_SPLIT_DELIM_CAPTURE, PREG_SPLIT_OFFSET_CAPTURE, PREG_GREP_INVERT, PREG_NO_ERROR, PREG_INTERNAL_ERROR,
    PREG_BACKTRACK_LIMIT_ERROR, PREG_RECURSION_LIMIT_ERROR, PREG_BAD_UTF8_ERROR, PREG_BAD_UTF8_OFFSET_ERROR,
    PREG_JIT_STACKLIMIT_ERROR, PCRE_JIT_SUPPORT, is_string(PCRE_VERSION), PCRE_VERSION_MAJOR >= 10);
"#,
        r#"0,w,1,2=a1,a,a,1;0,w,1=b,b,b;
array(3) {
  [0]=>
  array(2) {
    [0]=>
    string(2) "a1"
    [1]=>
    int(0)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  [2]=>
  array(2) {
    [0]=>
    string(1) "1"
    [1]=>
    int(1)
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "b"
    [1]=>
    int(2)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "b"
    [1]=>
    int(2)
  }
  [2]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
}
string(2) "xx"
int(2)
string(6) "a2b4c6"
string(2) "ab"
string(4) "a1.5"

Warning: Array to string conversion in /case.php on line 8
string(6) "aArray"
string(2) "a1"

Fatal error: Uncaught TypeError: strtoupper(): Argument #1 ($string) must be of type string, array given in /case.php:10
Stack trace:
#0 [internal function]: strtoupper(Array)
#1 /case.php(10): preg_replace_callback('/\\d/', 'strtoupper', 'a1')
#2 {main}
  thrown in /case.php on line 10
"#.as_bytes(),
        255,
    );
}

#[test]
fn captures() {
    super::assert_php(
        r#"<?php
$matches = [];
$n = preg_match("/(\d+)-(\w+)/", "id-42foo, more", $matches);
print_r($matches);
echo "count=$n\n";
preg_match_all("/(\w+)=(\d+)/", "a=1 b=22 c=333", $all);
print_r($all);
echo preg_replace_callback("/\d+/", function ($m) { return "[" . $m[0] . "]"; }, "x1 y22 z333"), "\n";
"#,
        r#"Array
(
)
count=0
Array
(
    [0] => Array
        (
            [0] => a=1
            [1] => b=22
            [2] => c=333
        )

    [1] => Array
        (
            [0] => a
            [1] => b
            [2] => c
        )

    [2] => Array
        (
            [0] => 1
            [1] => 22
            [2] => 333
        )

)
x[1] y[22] z[333]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn delimiters_modifiers() {
    // PCRE2 10.42 and 10.46 report the offending byte. The 10.50
    // reference reports the next position for these two diagnostics.
    let (closing, quantifier) = if super::library_version("lib-pcre") < (10, 50) {
        ("3", "2")
    } else {
        ("4", "3")
    };
    super::assert_php(
        r#"<?php
// delimiter parsing (pcre_get_compiled_regex_cache_ex)
var_dump(preg_match('{a{2}}', 'xaay'));
var_dump(preg_match('(a(b)c)', 'zabcz', $m), $m);
var_dump(preg_match('[a[bc]d]', 'abd'));
var_dump(preg_match('<a<b>>', 'a<b>'));
var_dump(preg_match('#a\#b#', 'a#b'));
var_dump(preg_match("  \n/x/", 'x'));
var_dump(preg_match('~a~i', 'A'));
var_dump(preg_match('%a\%%', 'a%'));
var_dump(preg_match('/a\/b/', 'a/b'));
var_dump(preg_match('{a\}b}', 'a}b'));

// errors
var_dump(preg_match('', 'x'));
var_dump(preg_last_error(), preg_last_error_msg());
var_dump(preg_match('   ', 'x'));
var_dump(preg_match('abc', 'x'));
var_dump(preg_match('\\abc\\', 'x'));
var_dump(preg_match("\0abc\0", 'x'));
var_dump(preg_match('/abc', 'x'));
var_dump(preg_match('(abc', 'x'));
var_dump(preg_match('{abc{}', 'x'));
var_dump(preg_match('/abc/e', 'x'));
var_dump(preg_match('/abc/k', 'x'));
var_dump(preg_match("/abc/\0", 'x'));
var_dump(preg_match('/abc/i m', 'ABC'));
var_dump(preg_match("/abc/i\n", 'ABC'));
var_dump(preg_match('/(abc/', 'x'));
var_dump(preg_match('/abc)/', 'x'));
var_dump(preg_match('/[a-/', 'x'));
var_dump(preg_match('/a{3,2}/', 'x'));
var_dump(preg_match('/(?<n>a)(?<n>b)/', 'ab'));
var_dump(preg_match('/\C/u', 'x'));
var_dump(preg_match('/x**/', 'x'));
var_dump(preg_match('/\p{Foo}/u', 'x'));
var_dump(preg_last_error(), preg_last_error_msg());

// modifiers
var_dump(preg_match('/^b$/m', "a\nb\nc"));
var_dump(preg_match('/^b$/', "a\nb\nc"));
var_dump(preg_match('/a.c/s', "a\nc"), preg_match('/a.c/', "a\nc"));
var_dump(preg_match('/a b c # comment
  /x', "abc"));
var_dump(preg_match('/b/A', "ab"), preg_match('/a/A', "ab"));
var_dump(preg_match('/a$/D', "a\n"), preg_match('/a$/', "a\n"));
var_dump(preg_match('/a+/U', "aaa", $m), $m);
var_dump(preg_match('/a+?/U', "aaa", $m), $m);
var_dump(preg_match('/(?<x>a)|(?<x>b)/J', "b", $m), $m);
var_dump(preg_match('/(a)(?<n>b)/n', "ab", $m), $m);
var_dump(preg_match('/\w+/u', "héllo wörld", $m), $m);
var_dump(preg_match('/\w+/', "héllo wörld", $m), $m);
var_dump(preg_match('/k/iu', "\u{212A}"), preg_match('/k/iur', "\u{212A}"));
var_dump(preg_match('/a/SX', "a"));
var_dump(preg_match('/./u', "\xff"));
var_dump(preg_last_error(), preg_last_error_msg());
var_dump(preg_match('/./u', "é", $m, 0, 1));
var_dump(preg_last_error(), preg_last_error_msg());
var_dump(preg_match('/./', "abc", $m, 0, 5));
var_dump(preg_last_error(), preg_last_error_msg(), $m);
"#,
        [
r#"int(1)
int(1)
array(2) {
  [0]=>
  string(3) "abc"
  [1]=>
  string(1) "b"
}
int(1)
int(1)
int(1)
int(1)
int(1)
int(1)
int(1)
int(1)

Warning: preg_match(): Empty regular expression in /case.php on line 15
bool(false)
int(1)
string(14) "Internal error"

Warning: preg_match(): Empty regular expression in /case.php on line 17
bool(false)

Warning: preg_match(): Delimiter must not be alphanumeric, backslash, or NUL byte in /case.php on line 18
bool(false)

Warning: preg_match(): Delimiter must not be alphanumeric, backslash, or NUL byte in /case.php on line 19
bool(false)

Warning: preg_match(): Delimiter must not be alphanumeric, backslash, or NUL byte in /case.php on line 20
bool(false)

Warning: preg_match(): No ending delimiter '/' found in /case.php on line 21
bool(false)

Warning: preg_match(): No ending matching delimiter ')' found in /case.php on line 22
bool(false)

Warning: preg_match(): No ending matching delimiter '}' found in /case.php on line 23
bool(false)

Warning: preg_match(): Unknown modifier 'e' in /case.php on line 24
bool(false)

Warning: preg_match(): Unknown modifier 'k' in /case.php on line 25
bool(false)

Warning: preg_match(): NUL byte is not a valid modifier in /case.php on line 26
bool(false)
int(1)
int(1)

Warning: preg_match(): Compilation failed: missing closing parenthesis at offset 4 in /case.php on line 29
bool(false)

Warning: preg_match(): Compilation failed: "#,
"unmatched closing parenthesis at offset ", closing,
r#" in /case.php on line 30
bool(false)

Warning: preg_match(): Compilation failed: missing terminating ] for character class at offset 3 in /case.php on line 31
bool(false)

Warning: preg_match(): Compilation failed: numbers out of order in {} quantifier at offset 5 in /case.php on line 32
bool(false)

Warning: preg_match(): Compilation failed: two named subpatterns have the same name (PCRE2_DUPNAMES not set) at offset 12 in /case.php on line 33
bool(false)

Warning: preg_match(): Compilation failed: using \C is incompatible with the 'u' modifier at offset 2 in /case.php on line 34
bool(false)

Warning: preg_match(): Compilation failed: "#,
"quantifier does not follow a repeatable item at offset ", quantifier,
r#" in /case.php on line 35
bool(false)

Warning: preg_match(): Compilation failed: unknown property after \P or \p at offset 7 in /case.php on line 36
bool(false)
int(1)
string(14) "Internal error"
int(1)
int(0)
int(1)
int(0)
int(1)
int(0)
int(1)
int(0)
int(1)
int(1)
array(1) {
  [0]=>
  string(1) "a"
}
int(1)
array(1) {
  [0]=>
  string(3) "aaa"
}
int(1)
array(4) {
  [0]=>
  string(1) "b"
  ["x"]=>
  string(1) "b"
  [1]=>
  string(0) ""
  [2]=>
  string(1) "b"
}
int(1)
array(3) {
  [0]=>
  string(2) "ab"
  ["n"]=>
  string(1) "b"
  [1]=>
  string(1) "b"
}
int(1)
array(1) {
  [0]=>
  string(6) "héllo"
}
int(1)
array(1) {
  [0]=>
  string(1) "h"
}
int(1)
int(0)
int(1)
bool(false)
int(4)
string(56) "Malformed UTF-8 characters, possibly incorrectly encoded"
bool(false)
int(5)
string(74) "The offset did not correspond to the beginning of a valid UTF-8 code point"
bool(false)
int(1)
string(14) "Internal error"
array(0) {
}
"#
].concat().as_bytes(),
        0,
    );
}

#[test]
fn match_flags() {
    super::assert_php(
        r#"<?php
// preg_match: trailing unmatched groups are trimmed, inner ones become ""
var_dump(preg_match('/(a)(b)?(c)?/', 'a', $m), $m);
var_dump(preg_match('/(a)(b)?(c)/', 'ac', $m), $m);
var_dump(preg_match('/(a)(b)?(c)?/', 'a', $m, PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match('/(a)(b)?(c)?/', 'xa', $m, PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match('/(a)(b)?(c)?/', 'xa', $m, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match('/(?<first>a)(?<second>b)?(?<third>c)?/', 'a', $m), $m);
var_dump(preg_match('/(?<first>a)(?<second>b)?(?<third>c)?/', 'a', $m, PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match('/(?<first>a)(?<second>b)?(?<third>c)?/', 'a', $m, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match('/(?<first>a)(?<second>b)?(?<third>c)?/', 'a', $m, PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match('/nomatch/', 'a', $m), $m);

// offsets
var_dump(preg_match('/\d/', 'a1b2c3', $m, PREG_OFFSET_CAPTURE, 2), $m);
var_dump(preg_match('/\d/', 'a1b2c3', $m, PREG_OFFSET_CAPTURE, -2), $m);
var_dump(preg_match('/\d/', 'a1b2c3', $m, PREG_OFFSET_CAPTURE, -100), $m);
var_dump(preg_match('/^b/', 'ab', $m, 0, 1));
var_dump(preg_match('/\Gb/', 'ab', $m, 0, 1));
var_dump(preg_match('/$/', 'ab', $m, PREG_OFFSET_CAPTURE, 2), $m);

// MARK
var_dump(preg_match('/(*MARK:A)a|(*MARK:B)b/', 'b', $m), $m);
var_dump(preg_match_all('/(*MARK:A)a|(*MARK:B)b|c/', 'abc', $m), $m);
var_dump(preg_match_all('/(*MARK:A)a|(*MARK:B)b/', 'ab', $m, PREG_SET_ORDER), $m);

// invalid flags
try { preg_match('/a/', 'a', $m, PREG_SET_ORDER); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump($m);
try { preg_match_all('/a/', 'a', $m, 3); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { preg_match('/a/', 'a', $m, 0, PHP_INT_MIN); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(preg_match('/a/', 'a', $m, 1024));

// preg_match_all orders
$s = "k1=v1; k2=; k3=v3";
var_dump(preg_match_all('/(\w+)=(\w*)/', $s, $m), $m);
var_dump(preg_match_all('/(\w+)=(\w*)/', $s, $m, PREG_SET_ORDER), $m);
var_dump(preg_match_all('/(\w+)=(\w+)?/', $s, $m, PREG_SET_ORDER | PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match_all('/(\w+)=(\w+)?/', $s, $m, PREG_PATTERN_ORDER | PREG_UNMATCHED_AS_NULL), $m);
var_dump(preg_match_all('/(\w+)=(\w+)?/', $s, $m, PREG_PATTERN_ORDER | PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match_all('/(?<k>\w+)=(?<v>\w+)?/', $s, $m), $m);
var_dump(preg_match_all('/(?<k>\w+)=(?<v>\w+)?/', $s, $m, PREG_SET_ORDER | PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match_all('/x/', $s, $m), $m);
var_dump(preg_match_all('/x/', $s, $m, PREG_SET_ORDER), $m);
var_dump(preg_match_all('/(x)/', $s));
var_dump(preg_match_all('/\d/', $s, $m, 0, 5), $m);

// empty matches advance by one character (UTF-8 aware with /u)
var_dump(preg_match_all('//', 'abc', $m, PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match_all('//u', 'äö', $m, PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match_all('/x*/', 'axxb', $m, PREG_OFFSET_CAPTURE), $m);
var_dump(preg_match_all('/a|/', 'aba', $m), $m);

// bad UTF-8 / offsets
var_dump(preg_match_all('/./u', "a\xffb", $m), $m, preg_last_error_msg());
var_dump(preg_match_all('/./u', "aéb", $m, 0, 2), preg_last_error_msg());
var_dump(preg_match('/./u', "aéb", $m, 0, 3), preg_last_error_msg(), $m);

// subject/pattern coercion
var_dump(preg_match('/1/', 123));
var_dump(preg_match('/\./', 1.5));
var_dump(preg_match('/^$/', null));
"#,
        r#"int(1)
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "a"
}
int(1)
array(4) {
  [0]=>
  string(2) "ac"
  [1]=>
  string(1) "a"
  [2]=>
  string(0) ""
  [3]=>
  string(1) "c"
}
int(1)
array(4) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "a"
  [2]=>
  NULL
  [3]=>
  NULL
}
int(1)
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(1)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(1)
  }
}
int(1)
array(4) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(1)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(1)
  }
  [2]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
  [3]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
}
int(1)
array(3) {
  [0]=>
  string(1) "a"
  ["first"]=>
  string(1) "a"
  [1]=>
  string(1) "a"
}
int(1)
array(7) {
  [0]=>
  string(1) "a"
  ["first"]=>
  string(1) "a"
  [1]=>
  string(1) "a"
  ["second"]=>
  NULL
  [2]=>
  NULL
  ["third"]=>
  NULL
  [3]=>
  NULL
}
int(1)
array(7) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  ["first"]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  ["second"]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
  [2]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
  ["third"]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
  [3]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    int(-1)
  }
}
int(1)
array(3) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  ["first"]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    int(0)
  }
}
int(0)
array(0) {
}
int(1)
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "2"
    [1]=>
    int(3)
  }
}
int(1)
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "3"
    [1]=>
    int(5)
  }
}
int(1)
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "1"
    [1]=>
    int(1)
  }
}
int(0)
int(1)
int(1)
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(0) ""
    [1]=>
    int(2)
  }
}
int(1)
array(2) {
  [0]=>
  string(1) "b"
  ["MARK"]=>
  string(1) "B"
}
int(3)
array(2) {
  [0]=>
  array(3) {
    [0]=>
    string(1) "a"
    [1]=>
    string(1) "b"
    [2]=>
    string(1) "c"
  }
  ["MARK"]=>
  array(2) {
    [0]=>
    string(1) "A"
    [1]=>
    string(1) "B"
  }
}
int(2)
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    ["MARK"]=>
    string(1) "A"
  }
  [1]=>
  array(2) {
    [0]=>
    string(1) "b"
    ["MARK"]=>
    string(1) "B"
  }
}
preg_match(): Argument #4 ($flags) must be a PREG_* constant
array(0) {
}
preg_match_all(): Argument #4 ($flags) must be a PREG_* constant
preg_match(): Argument #5 ($offset) must be greater than -9223372036854775808
int(1)
int(3)
array(3) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "k1=v1"
    [1]=>
    string(3) "k2="
    [2]=>
    string(5) "k3=v3"
  }
  [1]=>
  array(3) {
    [0]=>
    string(2) "k1"
    [1]=>
    string(2) "k2"
    [2]=>
    string(2) "k3"
  }
  [2]=>
  array(3) {
    [0]=>
    string(2) "v1"
    [1]=>
    string(0) ""
    [2]=>
    string(2) "v3"
  }
}
int(3)
array(3) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "k1=v1"
    [1]=>
    string(2) "k1"
    [2]=>
    string(2) "v1"
  }
  [1]=>
  array(3) {
    [0]=>
    string(3) "k2="
    [1]=>
    string(2) "k2"
    [2]=>
    string(0) ""
  }
  [2]=>
  array(3) {
    [0]=>
    string(5) "k3=v3"
    [1]=>
    string(2) "k3"
    [2]=>
    string(2) "v3"
  }
}
int(3)
array(3) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "k1=v1"
    [1]=>
    string(2) "k1"
    [2]=>
    string(2) "v1"
  }
  [1]=>
  array(3) {
    [0]=>
    string(3) "k2="
    [1]=>
    string(2) "k2"
    [2]=>
    NULL
  }
  [2]=>
  array(3) {
    [0]=>
    string(5) "k3=v3"
    [1]=>
    string(2) "k3"
    [2]=>
    string(2) "v3"
  }
}
int(3)
array(3) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "k1=v1"
    [1]=>
    string(3) "k2="
    [2]=>
    string(5) "k3=v3"
  }
  [1]=>
  array(3) {
    [0]=>
    string(2) "k1"
    [1]=>
    string(2) "k2"
    [2]=>
    string(2) "k3"
  }
  [2]=>
  array(3) {
    [0]=>
    string(2) "v1"
    [1]=>
    NULL
    [2]=>
    string(2) "v3"
  }
}
int(3)
array(3) {
  [0]=>
  array(3) {
    [0]=>
    array(2) {
      [0]=>
      string(5) "k1=v1"
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(3) "k2="
      [1]=>
      int(7)
    }
    [2]=>
    array(2) {
      [0]=>
      string(5) "k3=v3"
      [1]=>
      int(12)
    }
  }
  [1]=>
  array(3) {
    [0]=>
    array(2) {
      [0]=>
      string(2) "k1"
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(2) "k2"
      [1]=>
      int(7)
    }
    [2]=>
    array(2) {
      [0]=>
      string(2) "k3"
      [1]=>
      int(12)
    }
  }
  [2]=>
  array(3) {
    [0]=>
    array(2) {
      [0]=>
      string(2) "v1"
      [1]=>
      int(3)
    }
    [1]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(-1)
    }
    [2]=>
    array(2) {
      [0]=>
      string(2) "v3"
      [1]=>
      int(15)
    }
  }
}
int(3)
array(5) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "k1=v1"
    [1]=>
    string(3) "k2="
    [2]=>
    string(5) "k3=v3"
  }
  ["k"]=>
  array(3) {
    [0]=>
    string(2) "k1"
    [1]=>
    string(2) "k2"
    [2]=>
    string(2) "k3"
  }
  [1]=>
  array(3) {
    [0]=>
    string(2) "k1"
    [1]=>
    string(2) "k2"
    [2]=>
    string(2) "k3"
  }
  ["v"]=>
  array(3) {
    [0]=>
    string(2) "v1"
    [1]=>
    string(0) ""
    [2]=>
    string(2) "v3"
  }
  [2]=>
  array(3) {
    [0]=>
    string(2) "v1"
    [1]=>
    string(0) ""
    [2]=>
    string(2) "v3"
  }
}
int(3)
array(3) {
  [0]=>
  array(5) {
    [0]=>
    array(2) {
      [0]=>
      string(5) "k1=v1"
      [1]=>
      int(0)
    }
    ["k"]=>
    array(2) {
      [0]=>
      string(2) "k1"
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(2) "k1"
      [1]=>
      int(0)
    }
    ["v"]=>
    array(2) {
      [0]=>
      string(2) "v1"
      [1]=>
      int(3)
    }
    [2]=>
    array(2) {
      [0]=>
      string(2) "v1"
      [1]=>
      int(3)
    }
  }
  [1]=>
  array(3) {
    [0]=>
    array(2) {
      [0]=>
      string(3) "k2="
      [1]=>
      int(7)
    }
    ["k"]=>
    array(2) {
      [0]=>
      string(2) "k2"
      [1]=>
      int(7)
    }
    [1]=>
    array(2) {
      [0]=>
      string(2) "k2"
      [1]=>
      int(7)
    }
  }
  [2]=>
  array(5) {
    [0]=>
    array(2) {
      [0]=>
      string(5) "k3=v3"
      [1]=>
      int(12)
    }
    ["k"]=>
    array(2) {
      [0]=>
      string(2) "k3"
      [1]=>
      int(12)
    }
    [1]=>
    array(2) {
      [0]=>
      string(2) "k3"
      [1]=>
      int(12)
    }
    ["v"]=>
    array(2) {
      [0]=>
      string(2) "v3"
      [1]=>
      int(15)
    }
    [2]=>
    array(2) {
      [0]=>
      string(2) "v3"
      [1]=>
      int(15)
    }
  }
}
int(0)
array(1) {
  [0]=>
  array(0) {
  }
}
int(0)
array(0) {
}
int(0)
int(3)
array(1) {
  [0]=>
  array(3) {
    [0]=>
    string(1) "2"
    [1]=>
    string(1) "3"
    [2]=>
    string(1) "3"
  }
}
int(4)
array(1) {
  [0]=>
  array(4) {
    [0]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(1)
    }
    [2]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(2)
    }
    [3]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(3)
    }
  }
}
int(3)
array(1) {
  [0]=>
  array(3) {
    [0]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(2)
    }
    [2]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(4)
    }
  }
}
int(4)
array(1) {
  [0]=>
  array(4) {
    [0]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(0)
    }
    [1]=>
    array(2) {
      [0]=>
      string(2) "xx"
      [1]=>
      int(1)
    }
    [2]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(3)
    }
    [3]=>
    array(2) {
      [0]=>
      string(0) ""
      [1]=>
      int(4)
    }
  }
}
int(4)
array(1) {
  [0]=>
  array(4) {
    [0]=>
    string(1) "a"
    [1]=>
    string(0) ""
    [2]=>
    string(1) "a"
    [3]=>
    string(0) ""
  }
}
bool(false)
array(1) {
  [0]=>
  array(0) {
  }
}
string(56) "Malformed UTF-8 characters, possibly incorrectly encoded"
bool(false)
string(74) "The offset did not correspond to the beginning of a valid UTF-8 code point"
int(1)
string(8) "No error"
array(1) {
  [0]=>
  string(1) "b"
}
int(1)
int(1)

Deprecated: preg_match(): Passing null to parameter #2 ($subject) of type string is deprecated in /case.php on line 62
int(1)
"#.as_bytes(),
        0,
    );
}

#[test]
fn matches_destructor() {
    super::assert_php(
        super::shared::PCRE_MATCHES_DESTRUCTOR,
        r#"release null
inner ["b","b"]
match [1,["a","a"]]
release null
inner ["b","b"]
all [2,[["a","a"],["a","a"]]]
release null
inner ["b","b"]
match [1,["a","a"]]
release null
inner ["b","b"]
all [2,[["a","a"],["a","a"]]]
release null
inner ["b","b"]
match [1,["a","a"]]
release null
inner ["b","b"]
all [2,[["a","a"],["a","a"]]]
release null
inner ["b","b"]
match [1,["a","a"]]
release null
inner ["b","b"]
all [2,[["a","a"],["a","a"]]]
NULL preg_match
release [["b",1],["b",1]]
NULL preg_match
release [["b",1],["b",1]]
NULL preg_match
release [["b",1],["b",1]]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn named_capture_shutdown() {
    super::assert_php(
        r#"<?php
preg_match('/(?<name>x)/', 'x', $matches);
echo $matches['name'], "\n";
"#,
        b"x\n",
        0,
    );
}

#[test]
fn preg_replace_arrays() {
    super::assert_php(
        r#"<?php
// preg_replace with array subjects/patterns/replacements and &$count
$subj = ["a1", "b2", "c3"];
var_dump(preg_replace('/\d/', 'N', $subj));
var_dump(preg_replace(['/a/', '/b/'], ['X', 'Y'], ["ab", "ba"]));
var_dump(preg_replace(['/a/', '/b/'], 'Z', "abcab"));
$c = 0;
var_dump(preg_replace('/a/', 'z', "banana", -1, $c), $c);
$c2 = 0;
var_dump(preg_replace('/x/', 'z', "banana", -1, $c2), $c2);
// nested arrays in subject are recursed? (they are not — each element as-is)
var_dump(preg_replace('/o/', '0', ["foo", ["bar"]]));

// limit applies per pattern; scalar replacement applies to every pattern
var_dump(preg_replace(['/a/', '/a/'], 'z', "aaaa", 1));
var_dump(preg_replace(['/a/', '/b/'], ['X'], "ab"));
$c3 = 0;
var_dump(preg_replace('/a/', 'z', "aaaa", 2, $c3), $c3);
// count arg write targets exactly the 5th slot
$lim = -1;
var_dump(preg_replace('/a/', 'z', "aa", $lim, $c3), $c3, $lim);
"#,
        r#"array(3) {
  [0]=>
  string(2) "aN"
  [1]=>
  string(2) "bN"
  [2]=>
  string(2) "cN"
}
array(2) {
  [0]=>
  string(2) "XY"
  [1]=>
  string(2) "YX"
}
string(5) "ZZcZZ"
string(6) "bznznz"
int(3)
string(6) "banana"
int(0)

Warning: Array to string conversion in /case.php on line 12
array(2) {
  [0]=>
  string(3) "f00"
  [1]=>
  string(5) "Array"
}
string(4) "zzaa"
string(1) "X"
string(4) "zzaa"
int(2)
string(2) "zz"
int(2)
int(-1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn replace_refs() {
    super::assert_php(
        r#"<?php
// backreference forms in the replacement string
$s = "John Smith, Jane Doe";
var_dump(preg_replace('/(\w+) (\w+)/', '$2 $1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\2 \1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${2}1 ${1}', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '$21', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '[$0]', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '[\0]', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\\\\1 \$1 $', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${1', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '${a}$', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '\\', $s));
var_dump(preg_replace('/(\w+) (\w+)/', '$9|\9|${99}', $s));
var_dump(preg_replace('/(a)(b)?/', '[$2|$1]', 'a ab'));
var_dump(preg_replace('/x/', "\\\0", 'axb'));
var_dump(preg_replace('/x/', "a\\", 'x'));
var_dump(preg_replace('/x/', "\\\\\\1", 'x'));

// limits and counts
var_dump(preg_replace('/a/', 'b', 'aaaa', 0, $c), $c);
var_dump(preg_replace('/a/', 'b', 'aaaa', 3, $c), $c);
var_dump(preg_replace('/a/', 'b', 'aaaa', -5, $c), $c);
var_dump(preg_replace('/a*/', '-', 'baaac', -1, $c), $c);
var_dump(preg_replace('/a*/', '-', 'baaac', 2, $c), $c);
var_dump(preg_replace('//u', '-', 'äöü', -1, $c), $c);
var_dump(preg_replace('/(?=a)/', '>', 'banana', -1, $c), $c);

// preg_filter only keeps subjects that matched
var_dump(preg_filter('/\d/', '#', ['a1', 'b', 'c2', 'k' => 'd3', 'e']));
var_dump(preg_filter('/\d/', '#', 'abc'));
var_dump(preg_filter('/\d/', '#', 'a1c'));
var_dump(preg_filter(['/\d/', '/[a-z]/'], ['#', '@'], ['a1', 'B', '1', 'k' => 'x']));

// array pattern / replacement shapes
var_dump(preg_replace(['/a/', '/b/', '/c/'], ['1', '2'], 'abc'));
var_dump(preg_replace(['/a/', '/b/'], [5 => 'X', 9 => 'Y'], 'ab'));
var_dump(preg_replace(['x' => '/a/', 'y' => '/b/'], 'Z', ['p' => 'ab', 7 => 'ba']));
try { preg_replace('/a/', ['x'], 'a'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(preg_replace(['/a/', '/(/'], 'x', 'aa'));
var_dump(preg_replace(['/a/', '/(/'], 'x', ['aa', 'bb']));
var_dump(preg_replace('/(/', 'x', ['aa', 'bb']));
var_dump(preg_replace('/a/', 'x', [1, 2.5, true, null, 'a']));

// replacement with UTF-8 and binary data
var_dump(preg_replace('/é/u', 'e', 'café é'));
var_dump(preg_replace("/\0/", '0', "a\0b\0"));
var_dump(preg_replace('/./u', 'x', "a\xffb"), preg_last_error_msg());

// preg_quote
var_dump(preg_quote('Hello.World?(1+1=2)[a-z]{3}^$|\\/#:!<>'));
var_dump(preg_quote('a/b#c', '/'));
var_dump(preg_quote('a/b#c', '#'));
var_dump(preg_quote("a\0b"));
var_dump(preg_quote(''));
var_dump(preg_quote('abc', ''));
var_dump(preg_quote('abc', 'bc'));
var_dump(preg_match('/' . preg_quote('1.5*[x]', '/') . '/', 'v1.5*[x]'));

// preg_grep
$a = ['a' => 'apple', 5 => 'banana', 'cherry', 'x' => 42, 'date'];
var_dump(preg_grep('/an/', $a));
var_dump(preg_grep('/an/', $a, PREG_GREP_INVERT));
var_dump(preg_grep('/^\d+$/', $a));
var_dump(preg_grep('/(/', $a));
var_dump(preg_grep('/./u', ['ok', "\xff", 'later']), preg_last_error_msg());
"#,
        b"string(20) \"Smith John, Doe Jane\"\nstring(20) \"Smith John, Doe Jane\"\nstring(22) \"Smith1 John, Doe1 Jane\"\nstring(2) \", \"\nstring(24) \"[John Smith], [Jane Doe]\"\nstring(24) \"[John Smith], [Jane Doe]\"\nstring(16) \"\\1 $1 $, \\1 $1 $\"\nstring(8) \"${1, ${1\"\nstring(12) \"${a}$, ${a}$\"\nstring(4) \"\\, \\\"\nstring(6) \"||, ||\"\nstring(10) \"[|a] [b|a]\"\nstring(4) \"a\\\0b\"\nstring(2) \"a\\\"\nstring(1) \"\\\"\nstring(4) \"aaaa\"\nint(0)\nstring(4) \"bbba\"\nint(3)\nstring(4) \"bbbb\"\nint(4)\nstring(6) \"-b--c-\"\nint(4)\nstring(4) \"-b-c\"\nint(2)\nstring(10) \"-\xc3\xa4-\xc3\xb6-\xc3\xbc-\"\nint(4)\nstring(9) \"b>an>an>a\"\nint(3)\narray(3) {\n  [0]=>\n  string(2) \"a#\"\n  [2]=>\n  string(2) \"c#\"\n  [\"k\"]=>\n  string(2) \"d#\"\n}\nNULL\nstring(3) \"a#c\"\narray(3) {\n  [0]=>\n  string(2) \"@#\"\n  [2]=>\n  string(1) \"#\"\n  [\"k\"]=>\n  string(1) \"@\"\n}\nstring(2) \"12\"\nstring(2) \"XY\"\narray(2) {\n  [\"p\"]=>\n  string(2) \"ZZ\"\n  [7]=>\n  string(2) \"ZZ\"\n}\npreg_replace(): Argument #1 ($pattern) must be of type array when argument #2 ($replacement) is an array, string given\n\nWarning: preg_replace(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 40\nNULL\n\nWarning: preg_replace(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 41\n\nWarning: preg_replace(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 41\narray(0) {\n}\n\nWarning: preg_replace(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 42\n\nWarning: preg_replace(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 42\narray(0) {\n}\narray(5) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(3) \"2.5\"\n  [2]=>\n  string(1) \"1\"\n  [3]=>\n  string(0) \"\"\n  [4]=>\n  string(1) \"x\"\n}\nstring(6) \"cafe e\"\nstring(4) \"a0b0\"\nNULL\nstring(56) \"Malformed UTF-8 characters, possibly incorrectly encoded\"\nstring(57) \"Hello\\.World\\?\\(1\\+1\\=2\\)\\[a\\-z\\]\\{3\\}\\^\\$\\|\\\\/\\#\\:\\!\\<\\>\"\nstring(7) \"a\\/b\\#c\"\nstring(6) \"a/b\\#c\"\nstring(6) \"a\\000b\"\nstring(0) \"\"\nstring(3) \"abc\"\nstring(4) \"a\\bc\"\nint(1)\narray(1) {\n  [5]=>\n  string(6) \"banana\"\n}\narray(4) {\n  [\"a\"]=>\n  string(5) \"apple\"\n  [6]=>\n  string(6) \"cherry\"\n  [\"x\"]=>\n  int(42)\n  [7]=>\n  string(4) \"date\"\n}\narray(1) {\n  [\"x\"]=>\n  int(42)\n}\n\nWarning: preg_grep(): Compilation failed: missing closing parenthesis at offset 1 in /case.php on line 65\nbool(false)\narray(1) {\n  [0]=>\n  string(2) \"ok\"\n}\nstring(56) \"Malformed UTF-8 characters, possibly incorrectly encoded\"\n",
        0,
    );
}

#[test]
fn utf_backslash_c_overflow() {
    super::assert_php(
        r#"<?php
// The /u modifier rejects byte matching at compile time on both engines.
// The inline UTF variant has a separate process test in php-cli/tests/pcre.rs.
var_dump(preg_match_all("/(.*)\\C/u", "\u{E0}", $m));
var_dump(preg_last_error() === PREG_INTERNAL_ERROR);
"#,
        r#"
Warning: preg_match_all(): Compilation failed: using \C is incompatible with the 'u' modifier at offset 6 in /case.php on line 4
bool(false)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn linked_version() {
    super::assert_php(
        r#"<?php
// requires: ffi
// PHP obtains PCRE_VERSION from the loaded library. The header versions
// can differ when a distribution updates PCRE2 without rebuilding PHP.
$version = PCRE_VERSION;
try {
    $lib = FFI::cdef('int pcre2_config_8(uint32_t what, void *where);');
    $buffer = $lib->new('char[128]');
    $lib->pcre2_config_8(11, $buffer); // PCRE2_CONFIG_VERSION
    $version = FFI::string($buffer);
} catch (FFI\Exception $e) {
    // A PHP build with private PCRE2 symbols exposes only the PHP constants.
}
var_dump(PCRE_VERSION === $version);
$constants = (new ReflectionExtension('pcre'))->getConstants();
var_dump($constants['PCRE_VERSION'] === $version);
var_dump(is_int(PCRE_VERSION_MAJOR), is_int(PCRE_VERSION_MINOR));
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
