<?php
$subject = "a ab b abc";
foreach (['~(a)?(b)?(c)?~', '~(?J)(?:(?<x>a)|(?<x>b))(?<tail>c)?~', '~(a)(*MARK:ok)(b)?~'] as $pattern) {
    foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL] as $flags) {
        preg_match($pattern, $subject, $first, $flags);
        preg_match_all($pattern, $subject, $rows, PREG_SET_ORDER | $flags);
        preg_match_all($pattern, $subject, $columns, PREG_PATTERN_ORDER | $flags);
        $callback = [];
        preg_replace_callback($pattern, function ($matches) use (&$callback) {
            $callback[] = $matches;
            return "";
        }, $subject, -1, $count, $flags);
        echo serialize([$first, $rows, $columns, $callback, $count]), "\n";
        if (isset($first['x']) && is_array($first['x'])) {
            $first['x'][0] = "changed";
            var_dump($first[1], $rows[0][1]);
        }
    }
}
var_dump(preg_split('~(:)(:)?~', 'aa::b:c', -1, PREG_SPLIT_DELIM_CAPTURE | PREG_SPLIT_OFFSET_CAPTURE));
