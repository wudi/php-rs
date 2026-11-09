<?php
// prepare_builtin_args caches, per Func, whether ANY argument needs the
// zpp_path_arg NUL check or a zpp_arg_override type. A builtin WITH a special
// must still run the exact per-argument checks; a plain one takes the fast
// skip. Exercise both, repeatedly, so the cached answer is used on every call
// after the first.

// --- zpp_arg_override: strtr's 2-arg form takes an array, 3-arg a string ---
$map = ['a' => 'A', 'bb' => 'B'];
echo strtr('a--bb--a', $map), "\n";
echo strtr('a--bb--a', 'ab', 'XY'), "\n";

// --- zpp_arg_override: hash_equals parses raw zvals, its own strict check ---
var_dump(hash_equals('secret', 'secret'));
var_dump(hash_equals('secret', 'other'));

// --- zpp_arg_override: number_format arg #1 is int|float ---
echo number_format(1234.5678, 2), "\n";

// --- zpp_path_arg: timezone_open arg #1 rejects an embedded NUL byte ---
try { timezone_open("UTC\0bad"); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }

// --- plain builtins (no special at any arg): the cached skip ---
echo strlen('hello'), "\n";
echo strtoupper('hello'), "\n";
var_dump(in_array(2, [1, 2, 3]));

// repeat so the cache hit path dominates
$n = 0;
for ($i = 0; $i < 20000; $i++) {
    $n += strlen(strtr('a--bb', $map));
    $n += (int) hash_equals('x', 'x');
    $n += (int) number_format($i, 0)[0];
    $n += strlen(strtoupper('ab'));
    $n += (int) in_array($i % 4, [0, 1, 2, 3]);
}
var_dump($n);
echo "done\n";
