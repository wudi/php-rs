<?php
// header_register_callback() (SAPI.c:111): the callback runs from
// sapi_send_headers before the headers go out, and is dropped once they have.
function cb() {
    echo "callback\n";
}
var_dump(header_register_callback('cb'));
// the callback fires at request shutdown even though nothing was printed
header_register_callback('no_such_function');
