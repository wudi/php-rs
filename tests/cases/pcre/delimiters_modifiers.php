<?php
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
