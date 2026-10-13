<?php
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
