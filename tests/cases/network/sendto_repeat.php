<?php
// stream_socket_sendto to an explicit address on a freshly bound UDP socket:
// the send must happen immediately, not wait for reactor readiness.
// ports are per-run, so only the payload and the send result are printed
function norm(string $s): string
{
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$ok = 0;
for ($k = 0; $k < 50; $k++) {
    $raw = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
    $rname = stream_socket_get_name($raw, false);
    $b = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
    $n = stream_socket_sendto($b, "direct-$k", 0, $rname);
    $got = stream_socket_recvfrom($raw, 100, 0, $from);
    if ($n === strlen("direct-$k") && $got === "direct-$k") {
        $ok++;
    }
    fclose($raw);
    fclose($b);
}
echo "ok=$ok/50\n";
echo norm($rname), "\n";
