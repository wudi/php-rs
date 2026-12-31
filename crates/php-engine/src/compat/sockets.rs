#[test]
fn setopt_linger_arrayobject() {
    super::assert_php(
        r#"<?php
// requires: sockets
// SO_LINGER / SO_*TIMEO accept objects via PROP_PURPOSE_ARRAY_CAST,
// so ArrayObject storage and declared object properties both work; an
// uninitialized typed property is treated as a missing key, and l_linger
// is range-checked against USHRT_MAX.

class Linger {
    public $l_onoff = 1;
    public $l_linger = 5;
}

class Timeout {
    public $sec = 1;
    public int $usec;
}

$socket = socket_create(AF_INET, SOCK_STREAM, SOL_TCP);
var_dump(socket_set_option($socket, SOL_SOCKET, SO_LINGER, new Linger()));
var_dump(socket_get_option($socket, SOL_SOCKET, SO_LINGER)["l_linger"]);

try {
    socket_set_option($socket, SOL_SOCKET, SO_RCVTIMEO, new Timeout());
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

$timeout = new Timeout();
$timeout->usec = 0;
var_dump(socket_set_option($socket, SOL_SOCKET, SO_RCVTIMEO, $timeout));
var_dump(socket_set_option($socket, SOL_SOCKET, SO_SNDTIMEO, $timeout));
var_dump(socket_get_option($socket, SOL_SOCKET, SO_SNDTIMEO));

try {
    socket_set_option($socket, SOL_SOCKET, SO_LINGER, new ArrayObject(['l_onoff' => 1, 'l_linger' => 70000]));
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"bool(true)
int(5)
socket_set_option(): Argument #4 ($value) must have key "usec"
bool(true)
bool(true)
array(2) {
  ["sec"]=>
  int(1)
  ["usec"]=>
  int(0)
}
socket_set_option(): Argument #4 ($value) "l_linger" must be between 0 and 65535
"#
        .as_bytes(),
        0,
    );
}
