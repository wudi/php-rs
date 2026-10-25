<?php
// stream_get_contents($length < -1) is a ValueError (streamsfuncs.c:448);
// $length = null means COPY_ALL and must not be rejected.
$t = tmpfile();
fwrite($t, 'abcd');
var_dump(stream_get_contents($t, 2, 1));
try {
    stream_get_contents($t, -2);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
rewind($t);
var_dump(stream_get_contents($t, null, 0));
rewind($t);
var_dump(stream_get_contents($t, -1, 0));
fclose($t);
