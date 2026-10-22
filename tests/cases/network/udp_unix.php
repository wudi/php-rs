<?php
// udp:// and unix:///udg:// transports, plus stream_socket_sendto/recvfrom.
// a per-run suffix keeps concurrent runs apart; it is masked out of the output
// below so the reference and php-rs still compare equal
$uniq = getmypid() . "-" . mt_rand();
function norm(string $s): string
{
    global $uniq;
    $s = str_replace($uniq, 'UNIQ', $s);
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$u = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
var_dump(norm(print_r($u, true)), $e, $m);
var_dump(stream_get_meta_data($u)["stream_type"]);
$uname = stream_socket_get_name($u, false);
echo norm($uname), "\n";

$c = stream_socket_client("udp://$uname", $e, $m);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
echo norm(stream_socket_get_name($c, false)), "\n";
echo norm(stream_socket_get_name($c, true)), "\n";

var_dump(fwrite($c, "ping"));
var_dump(stream_socket_recvfrom($u, 10, 0, $addr));
echo norm($addr), "\n";

// sendto to an explicit address, from a bound (unconnected) socket
$raw = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
$rname = stream_socket_get_name($raw, false);
$bound = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
var_dump(stream_socket_sendto($bound, "direct", 0, $rname));
var_dump(stream_socket_recvfrom($raw, 20, 0, $a2));
echo norm($a2), "\n";

// a bad address in sendto
var_dump(stream_socket_sendto($bound, "x", 0, "nohostport"));

// a connected datagram socket cannot sendto a different peer
var_dump(stream_socket_sendto($c, "x", 0, $rname));

// writing to a bound datagram socket has no peer
var_dump(fwrite($u, "nope"));

// unix stream sockets
$path = sys_get_temp_dir() . "/php-rs-net-test-$uniq.sock";
@unlink($path);
$s = stream_socket_server("unix://$path", $e, $m);
var_dump(norm(print_r($s, true)), $e, $m);
var_dump(stream_get_meta_data($s)["stream_type"]);
var_dump(norm(var_export(stream_socket_get_name($s, false), true)));
$c = stream_socket_client("unix://$path", $e, $m, 2);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
$a = stream_socket_accept($s, 2);
var_dump(norm(print_r($a, true)));
fwrite($c, "unix\n");
var_dump(fgets($a));
fclose($c);
fclose($a);
fclose($s);
@unlink($path);

// unix datagram sockets
$upath = sys_get_temp_dir() . "/php-rs-net-test-$uniq.udg";
@unlink($upath);
$d = stream_socket_server("udg://$upath", $e, $m, STREAM_SERVER_BIND);
var_dump(norm(print_r($d, true)), $e, $m);
var_dump(stream_get_meta_data($d)["stream_type"]);
$dc = stream_socket_client("udg://$upath", $e, $m);
var_dump(norm(print_r($dc, true)), $e, $m);
fwrite($dc, "udg");
// the sender's address is uninitialised memory in the reference for an
// unnamed udg client, so only the payload is compared
var_dump(stream_socket_recvfrom($d, 10));
fclose($dc);
fclose($d);
@unlink($upath);

// binding twice fails; the unix failure text has no errno. The warning is
// captured instead of printed because it embeds the per-run path.
$path2 = sys_get_temp_dir() . "/php-rs-net-test2-$uniq.sock";
@unlink($path2);
$s1 = stream_socket_server("unix://$path2", $e, $m);
$s2 = @stream_socket_server("unix://$path2", $e, $m);
echo norm(error_get_last()["message"]), "\n";
var_dump($s2, $e, $m);

// shutdown constants: an invalid $how is a ValueError
try {
    stream_socket_shutdown($s1, 5);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_RD));
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_WR));
var_dump(stream_socket_shutdown($s1, STREAM_SHUT_RDWR));
fclose($s1);
@unlink($path2);
