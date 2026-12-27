<?php
// Reuse one pattern and binary subject across different replacement and
// capture operations. A complete run of matches is not a capture vector.
class Replacer {
    private function encode(array $m): string {
        return rawurlencode($m[0]);
    }

    private function upper(array $m): string {
        return strtoupper($m[0]);
    }

    private function form(array $m): string { return urlencode($m[0]); }
    private function decode(array $m): string { return urldecode($m[0]); }
    private function raw(array $m): string { return rawurldecode($m[0]); }
    private function lower(array $m): string { return strtolower($m[0]); }

    public function apply($pattern, $method, $subject) {
        return preg_replace_callback($pattern, [$this, $method], $subject);
    }
}

$r = new Replacer;
$pattern = '~(*NO_JIT)[a-z /\x00]+~';
$text = "a b:cd/3e\0";
for ($i = 0; $i < 150; ++$i) {
    $r->apply($pattern, 'encode', $text);
    $r->apply($pattern, 'upper', $text);
}
foreach ([$text, '', 'ABC', str_repeat('a:', 4), str_repeat('a:', 9),
          str_repeat(' ', 64), str_repeat(' ', 65), $text] as $s) {
    var_dump(preg_replace($pattern, '-', $s));
    var_dump($r->apply($pattern, 'encode', $s), $r->apply($pattern, 'upper', $s));
    var_dump(preg_match($pattern, $s, $matches, PREG_OFFSET_CAPTURE), $matches);
    var_dump(preg_replace($pattern, '<$0>', $s));
}

// Adjacent matches may not combine partial percent escapes.
foreach (['~[^:]+~', '~.~s'] as $re) {
    foreach (['form', 'decode', 'raw', 'lower', 'encode', 'upper'] as $method) {
        $s = "%41:+~ %:2B:AbC\xFF";
        if ($re === '~.~s') $s = '%41+%2B';
        for ($i = 0; $i < 3; ++$i) {
            $result = $r->apply($re, $method, $s);
        }
        var_dump(bin2hex($result));
    }
}
$upper = static fn(array $m): string => strtoupper($m[0]);
foreach (['~a(*MARK:x)~', '~(a)~', '~(?=a)~', '~a\Kb~', '~.~u'] as $re) {
    foreach (['aba', 'aba', "\xff", 'aba'] as $subject) {
        preg_replace($re, '_', $subject);
        var_dump(preg_replace_callback($re, $upper, $subject), preg_last_error());
        preg_match($re, $subject, $matches);
        var_dump($matches);
    }
}

// A callback can reenter the same cache site and throw after a prior match.
$seen = [];
try {
    preg_replace_callback($pattern, function ($m) use (&$seen, $pattern, $text) {
        $seen[] = $m[0];
        if (count($seen) === 2) {
            throw new RuntimeException('stop');
        }
        return preg_replace($pattern, '!', $text);
    }, $text);
} catch (RuntimeException $e) {
    var_dump($e->getMessage(), $seen);
}
try {
    preg_replace_callback($pattern, [$r, 'upper'], 'ABC');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$old = ini_get('pcre.backtrack_limit');
foreach (['10000', '10000', '1', '10000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump($r->apply($pattern, 'upper', $text), preg_last_error());
}
ini_set('pcre.backtrack_limit', $old);
