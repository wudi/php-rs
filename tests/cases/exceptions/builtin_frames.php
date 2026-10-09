<?php
// usort callback throw: trace shows usort frame too
function cmp($a, $b) { throw new Exception("cmp"); }
try { $arr = [3, 1, 2]; usort($arr, 'cmp'); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
// preg_replace_callback
function cb($m) { throw new Exception("pc"); }
try { preg_replace_callback('/a/', 'cb', "aaa"); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}

// array_map callback throw: internal frame + builtin frame
function dbl($x) { throw new Exception("in callback"); }
try { array_map('dbl', [1]); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
