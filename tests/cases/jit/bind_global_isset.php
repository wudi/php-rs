<?php
// A read-only `global` array plus isset/empty on a dimension compiles: the
// JIT re-reads the VM's current global on every call (the variant survives
// across requests) and deopts if the tag no longer matches. A body that
// writes the bound CV keeps the interpreter's ZRef alias.

$wp_actions = ['init' => 3, 'wp_loaded' => 1, 'zero' => 0];

function did_action($hook) {
    global $wp_actions;
    if (!isset($wp_actions[$hook])) {
        return 0;
    }
    return $wp_actions[$hook];
}

function has_nonempty($hook) {
    global $wp_actions;
    return !empty($wp_actions[$hook]);
}

function is_set($hook) {
    global $wp_actions;
    return isset($wp_actions[$hook]);
}

// read-only: fast path. int/string keys, missing keys, null and 0 values
foreach (['init', 'wp_loaded', 'zero', 'nil', 'nope', 0, '0'] as $k) {
    var_dump(did_action($k));
    var_dump(has_nonempty($k));
    var_dump(is_set($k));
}

// repeated calls force JIT entry and native returns
$n = 0;
for ($i = 0; $i < 30000; $i++) {
    $n += did_action('init');
    $n += did_action('missing');
    $n += (int) is_set('init');
    $n += (int) has_nonempty('zero');
}
var_dump($n);

// the global's value changes at runtime: a tag-stable array keeps the fast
// path, but a tag change (array -> int) must deopt to the interpreter
$wp_actions = ['init' => 9, 'other' => 7];
var_dump(did_action('init'));
var_dump(has_nonempty('other'));
// same outer tag (array) but a different element shape: the runtime helper
// must deopt so DimGet does not read a string word as an int
$wp_actions = ['init' => 'nine', 'other' => 'seven'];
var_dump(did_action('init'));
var_dump(is_set('other'));
$wp_actions = ['init' => 1, 'other' => 'mixed'];
var_dump(did_action('init'));
$wp_actions = 42;
var_dump(did_action('init'));
var_dump(is_set('init'));
$wp_actions = null;
var_dump(is_set('init'));

// back to an array for the write-path checks
$wp_actions = ['a' => 1];

// a body that WRITES the bound CV must not compile: the interpreter's
// `global` is an alias, so the write must reach the global
function bump($k) {
    global $wp_actions;
    $wp_actions[$k] = ($wp_actions[$k] ?? 0) + 1;
    return $wp_actions[$k];
}
var_dump(bump('a'));
var_dump(bump('a'));
var_dump($wp_actions);

// a read-only body that CALLS out still lowers `BindGlobal`: no lowered op
// writes the global table, and a call that could reach one deopts and replays
// the whole body, so the per-entry re-read stays accurate
function plus($a, $b) { return $a + $b; }
function via_call($k) {
    global $wp_actions;
    return isset($wp_actions[$k]) ? plus($wp_actions[$k], count($wp_actions)) : -1;
}
var_dump(via_call('a'));
$n = 0;
for ($i = 0; $i < 30000; $i++) { $n += via_call('a'); }
var_dump($n);
// a later native entry picks up the new value, and a tag change deopts
$wp_actions = ['a' => 10, 'b' => 20];
var_dump(via_call('b'));
$wp_actions = 5;
var_dump(via_call('a'));

// a global of strings exercises the M_ARR_STR shape: element reads are
// strings, and empty() must use PHP truthiness ("0" and "" are empty)
$g_strings = ['a' => 'hello', 'b' => '', '0' => 'zero'];
function get_string($k) {
    global $g_strings;
    return isset($g_strings[$k]) ? $g_strings[$k] : 'missing';
}
function nonempty_string($k) {
    global $g_strings;
    return !empty($g_strings[$k]);
}
foreach (['a', 'b', '0', 'zz'] as $k) {
    var_dump(get_string($k));
    var_dump(nonempty_string($k));
}
$s = '';
for ($i = 0; $i < 20000; $i++) { $s .= get_string('a'); }
var_dump(strlen($s));

echo "done\n";
