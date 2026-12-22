<?php
$labels = $cases = '';
for ($i = 0; $i < 1024; $i++) {
    $labels .= "$i => $i,";
    $cases .= "case $i: return $i;";
}
eval('function strictPoll($x) { return match($x) {' . $labels . 'default => -1}; }');
eval('function loosePoll($x) { switch($x) {' . $cases . 'default: return -1;} }');
function checkPoll() {
    $keys = [0, 1023, -1, '1023', 513, 1024, 1, 999, '0', null, 11.0];
    $a = $b = 0;
    for ($i = 0; $i < 4096; $i++) {
        $x = $keys[$i % count($keys)];
        $a += strictPoll($x);
        $b += loosePoll($x);
    }
    echo $a, ' ', $b, "\n";
}
checkPoll();
set_time_limit(60);
try { checkPoll(); }
finally { set_time_limit(0); }
checkPoll();
