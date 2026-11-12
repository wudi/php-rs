<?php
// ftp_url_stat_mdtm_no_digits.phpt: a shorter MDTM response must not expose
// digits left in the control buffer by the preceding SIZE response.
if (($argv[1] ?? '') === 'server') {
    $server = stream_socket_server('tcp://127.0.0.1:0');
    echo stream_socket_get_name($server, false), "\n";
    flush();
    $conn = stream_socket_accept($server, 5);
    if (!$conn) exit(1);
    fwrite($conn, "220 ready\r\n");
    while (($line = fgets($conn)) !== false) {
        $cmd = explode(' ', trim($line))[0];
        $reply = match ($cmd) {
            'USER' => '331 password required',
            'PASS' => '230 logged in',
            'CWD' => '550 not a directory',
            'TYPE' => '200 binary',
            'SIZE' => '213 10 bytes (19991005213102)',
            'MDTM' => '213 unknown',
            'QUIT' => '221 bye',
            default => '500 unsupported',
        };
        fwrite($conn, $reply . "\r\n");
        if ($cmd === 'QUIT') break;
    }
    fclose($conn);
    fclose($server);
    exit(0);
}
$process = proc_open([PHP_BINARY, '-n', __FILE__, 'server'], [1 => ['pipe', 'w']], $pipes);
$addr = trim(fgets($pipes[1]));
$stat = stat("ftp://$addr/mdtmnodigits");
var_dump($stat['size'], $stat['mtime']);
fclose($pipes[1]);
var_dump(proc_close($process));
