<?php
declare(strict_types=1);

function matchStatus(string $pattern, string $subject, int $offset = 0): void {
    $hit = preg_match($pattern, $subject);
    $error = preg_last_error();
    $rc = preg_match($pattern, $subject, $matches, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL, $offset);
    var_dump($hit, $error, $rc, preg_last_error(), $matches);
}

$pattern = '~^(?<word>a+)(b)?$~';
ini_set('pcre.jit', '0');
for ($i = 0; $i < 150; ++$i) {
    preg_match($pattern, 'aaaa');
    preg_match($pattern, 'aaaa!');
}
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $name) {
    $initial = ini_get($name);
    foreach (['0', $initial, '1', '0'] as $limit) {
        ini_set($name, $limit);
        foreach (['aaaa', 'aaaa!', 'aaaa'] as $text) {
            matchStatus($pattern, $text);
        }
    }
    ini_restore($name);
    matchStatus($pattern, 'aaaa');
}

// The old pattern keeps its compilation mode. A new one sees the live JIT setting.
foreach (['1', '0', '1'] as $jit) {
    ini_set('pcre.jit', $jit);
    ini_set('pcre.recursion_limit', '1');
    matchStatus($pattern, 'aaaa');
    matchStatus("~(?#jit$jit)^(?<word>a+)(b)?$~", 'aaaa');
    ini_restore('pcre.recursion_limit');
}
ini_restore('pcre.jit');
foreach (["é\0β", "é\xffβ", "é\0β"] as $text) {
    foreach ([0, 1, 2, -2, 0] as $offset) {
        matchStatus('~(?<letter>β)(!)?~u', $text, $offset);
        matchStatus('~(\x00|\xff)(.)~s', $text, $offset);
    }
}

// The next native search sees changes made in the callback even without
// a nested preg_* call. An empty match also performs an anchored retry.
foreach (['~(*NO_JIT)([a-z]+)~', '~(*NO_JIT)(?=a)|a~'] as $re) {
    foreach ([false, true] as $nested) {
        $out = preg_replace_callback($re, static function ($m) use ($nested) {
            ini_set('pcre.backtrack_limit', '0');
            if ($nested) {
                var_dump(preg_match('~(*NO_JIT)q~', 'q'), preg_last_error());
            }
            return '!';
        }, 'ab cd ef', -1, $count);
        var_dump($out, $count, preg_last_error(), preg_last_error_msg());
        ini_restore('pcre.backtrack_limit');
        matchStatus($re, 'ab cd ef');
    }
}

class LimitOnCast {
    public function __toString(): string {
        ini_set('pcre.backtrack_limit', '0');
        return '!';
    }
}
var_dump(preg_replace_callback('~(*NO_JIT)\\w+~', static fn($m) => new LimitOnCast(), 'ab cd', -1, $count));
var_dump($count, preg_last_error());
ini_restore('pcre.backtrack_limit');

// Leave a cached success untouched while another pattern cycles the limits.
// After a full wrap the original success must still obey the new limit.
$probe = '~(*NO_JIT)^ab+$~';
var_dump(preg_match($probe, 'abb'));
for ($i = 0; $i < 255; ++$i) {
    ini_set('pcre.backtrack_limit', (string)(100 + $i));
    preg_match('~(*NO_JIT).~', 'x');
}
ini_set('pcre.backtrack_limit', '0');
var_dump(preg_match($probe, 'abb'), preg_last_error());
ini_restore('pcre.backtrack_limit');
var_dump(preg_match($probe, 'abb'), preg_last_error());
