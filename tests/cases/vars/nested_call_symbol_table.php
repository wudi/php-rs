<?php
$shared = 'global';
function nestedSymbols($argument) {
    var_dump(array_keys(get_defined_vars()));
    $local = 'shared';
    $$local = 'local';
    var_dump($$local);
    unset($shared);
    var_dump(isset($$local));
}
call_user_func('nestedSymbols', 1);
var_dump($shared);
