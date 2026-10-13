<?php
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
