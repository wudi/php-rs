<?php
// stream_get_filters / stream_filter_register ownership rules
// (user_filters.c:487, :526).
var_dump(stream_get_filters());
// registering an existing built-in factory name fails
var_dump(stream_filter_register('string.rot13', 'stdClass'));
// an empty name or class is a ValueError
foreach ([['', 'X'], ['y', '']] as [$n, $c]) {
    try {
        stream_filter_register($n, $c);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
// a user filter name is listed after the built-ins
var_dump(stream_filter_register('my.filter', 'stdClass'));
var_dump(stream_get_filters());
