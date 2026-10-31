<?php
// proc_open ["redirect", fd] descriptor specs

// redirect stderr to stdout's pipe
$p = proc_open('echo out; echo err 1>&2', [1 => ['pipe','w'], 2 => ['redirect', 1]], $pipes);
echo stream_get_contents($pipes[1]);
echo 'pipes2: ', gettype($pipes[2] ?? null), "\n";
proc_close($p);

// forward reference: the redirect target is parsed after the redirect itself
$p = proc_open('echo fwd', [1 => ['redirect', 2], 2 => ['pipe','w']], $pipes);
var_dump(is_resource($p));
if (is_resource($p)) { echo stream_get_contents($pipes[2]); proc_close($p); }

// redirect to a non-stdio fd that exists in the spec
$p = proc_open('echo x', [3 => ['pipe','w'], 4 => ['redirect', 3]], $pipes);
var_dump(is_resource($p));
if (is_resource($p)) proc_close($p);

// redirect to a target not in the spec and outside 0-2: warning + false
$p = proc_open('echo x', [1 => ['pipe','w'], 2 => ['redirect', 9]], $pipes);
var_dump($p);

// stderr redirected to a file, append mode
// per-run path: a fixed name collides when the suite runs this case twice at once
$f = tempnam(sys_get_temp_dir(), 'proc_redir');
$w = fopen($f, 'w'); fwrite($w, "start\n"); fclose($w);
$p = proc_open('sh -c "echo appended 1>&2"', [2 => ['file', $f, 'a']], $pipes);
proc_close($p);
$r = fopen($f, 'r'); echo stream_get_contents($r); fclose($r);
unlink($f);

// non-int target
try { proc_open('echo x', [1 => ['redirect', '1']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
// missing target
try { proc_open('echo x', [1 => ['redirect']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// missing parameters for other descriptor types
try { proc_open('echo x', [1 => ['pipe']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { proc_open('echo x', [1 => ['file']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
