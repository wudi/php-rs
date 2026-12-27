<?php
class ReplaceTarget {
    private function replace($capture) {
        echo debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
        if ($capture[0] === 'x') throw new RuntimeException('hit');
        return '!';
    }
    public function run($text, &$count) {
        return preg_replace_callback('/x/', [$this, 'replace'], $text, -1, $count);
    }
}
$target = new ReplaceTarget();
$alias =& $count;
foreach (['abc', 'abc', 'x', 'abc'] as $input) {
    $count = 8;
    try {
        var_dump($target->run($input, $count), $alias);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['replace', 'missing'] as $method) {
    try {
        preg_replace_callback('/x/', [$target, $method], 'abc');
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
$pattern = '/(?<letter>x)/u';
$aliasMatches =& $matches;
foreach (['abc', 'abc', 'xx', "\xff", 'abc', 'abc'] as $input) {
    $matches = null;
    var_dump(preg_match_all($pattern, $input, $matches, PREG_SET_ORDER | PREG_OFFSET_CAPTURE),
        $aliasMatches, preg_last_error());
}
var_dump(preg_match_all($pattern, 'abc', $matches, PREG_PATTERN_ORDER), $matches);
class OldOutput {
    public function __destruct() {
        echo "released\n";
        preg_match('/a/', 'a');
    }
}
$matches = new OldOutput;
var_dump(preg_match_all($pattern, 'abc', $matches, PREG_SET_ORDER), $matches);
