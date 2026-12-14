<?php
class OldMatches {
    public function __destruct() {
        global $matches;
        echo "release ", json_encode($matches), "\n";
        $matches = ['changed'];
        preg_match('/(b)/', 'abc', $inner);
        echo "inner ", json_encode($inner), "\n";
    }
}
function replaceMatches() {
    global $matches;
    for ($i = 0; $i < 4; ++$i) {
        $matches = ($i & 1) ? [new OldMatches] : new OldMatches;
        $count = preg_match('/(a)/', 'ab', $matches);
        echo "match ", json_encode([$count, $matches]), "\n";
        $matches = new OldMatches;
        $count = preg_match_all('/(a)/', 'aa', $matches);
        echo "all ", json_encode([$count, $matches]), "\n";
    }
}
replaceMatches();

class ThrowingMatch {
    public function __destruct() {
        global $matches;
        echo gettype($matches), ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)[1]['function'], "\n";
        $matches = 'edited';
        throw new RuntimeException('release');
    }
}
function replaceOffsets() {
    global $matches;
    for ($i = 0; $i < 3; ++$i) {
        $matches = [['old', new ThrowingMatch]];
        try {
            preg_match('/(b)/', 'abc', $matches, PREG_OFFSET_CAPTURE);
        } catch (RuntimeException $e) {
            echo $e->getMessage(), ' ', json_encode($matches), "\n";
        }
    }
}
replaceOffsets();
