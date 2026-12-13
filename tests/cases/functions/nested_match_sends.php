<?php
// Completing a fused preg_match must leave the pending outer call intact.
function packet($label, $result) { return [$label, $result, func_num_args()]; }
function matchInCall($pattern, $subject, $flags, $offset) {
    $a = packet('three', preg_match($pattern, $subject, $out));
    $b = packet('four', preg_match($pattern, $subject, $out, $flags));
    $c = packet('five', preg_match($pattern, $subject, $out, $flags, $offset));
    return [$a, $b, $c, $out];
}
for ($i = 0; $i < 300; ++$i) {
    $r = matchInCall('/a/', 'ba', 0, 1);
}
var_dump($r, matchInCall('/a/', 'ba', PREG_OFFSET_CAPTURE, 1), matchInCall('/a/', 'ba', 0, 2));
