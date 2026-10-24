<?php
// fsockopen passes no context, so no default-context resource is allocated and
// resource ids start at 4 (fsock.c:111).
$code = null;
$err = null;
$a = pfsockopen('udp://127.0.0.1', '63844', $code, $err, -1);
var_dump(get_resource_id($a));
$b = pfsockopen('udp://127.0.0.1', '63844', $code, $err, -1);
var_dump($a === $b, get_resource_id($b));
var_dump(get_resource_id(STDIN), get_resource_id(STDOUT));
