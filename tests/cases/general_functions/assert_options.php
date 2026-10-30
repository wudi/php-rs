<?php
// assert()/assert_options() and the deprecated assert.* ini handlers.
function cb($file, $line, $unused, $desc) { echo "cb: $desc\n"; }

assert_options(ASSERT_EXCEPTION, 0);
assert_options(ASSERT_WARNING, 0);

var_dump(assert(true));
var_dump(assert_options(ASSERT_ACTIVE, 1));
var_dump(assert_options(ASSERT_CALLBACK, 'cb'));
var_dump(assert_options(ASSERT_CALLBACK));
var_dump(assert(false));
assert_options(ASSERT_WARNING, 1);
assert(false);
assert_options(ASSERT_CALLBACK, null);
var_dump(assert_options(ASSERT_CALLBACK));
assert_options(ASSERT_WARNING, 0);

assert_options(ASSERT_EXCEPTION, 1);
try {
    assert(false, 'thrown');
} catch (AssertionError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

try {
    assert_options(42);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// a callback that is not callable throws from call_user_function
assert_options(ASSERT_CALLBACK, 'no_such_function');
assert_options(ASSERT_EXCEPTION, 0);
try {
    assert(false);
} catch (Error $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
