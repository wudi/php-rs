<?php

// Cranelift Tier-10: cold-branch deopt pruning (functions, inlined helpers, and
// OSR loops), string object properties, switch Case/CaseStrict, omitted literal
// default parameters, and strspn/strcspn/substr_count intrinsics.

class Scanner {
    public string $buf;
    public int $pos = 0;

    public function __construct(string $buf) {
        $this->buf = $buf;
    }

    // Cold `throw new InvalidArgumentException` guard + string property + strspn/strcspn + default param
    public function scanToken(int $minLen = 1): int {
        if ($minLen < 0) {
            throw new InvalidArgumentException("minLen must be >= 0, got $minLen");
        }
        $ws = strspn($this->buf, " \t\n", $this->pos);
        $this->pos += $ws;
        $tok = strcspn($this->buf, " \t\n", $this->pos);
        if ($tok < $minLen) {
            return -1;
        }
        $this->pos += $tok;
        return $tok;
    }

    // Switch statement (Case) + string property + substr_count
    public function scoreKind(string $kind): int {
        switch ($kind) {
            case 'tag':
                return substr_count($this->buf, '<');
            case 'word':
                return strlen($this->buf);
            case 'bad':
                throw new RuntimeException('bad kind');
            default:
                return 0;
        }
    }
}

// Helper with cold guard inlined into caller
function safeScale(int $x, int $factor): int {
    if ($factor === 0) {
        throw new DomainException('zero factor');
    }
    return $x * $factor + 1;
}

function runInlinedCaller(int $n, int $factor): int {
    $sum = 0;
    for ($i = 1; $i <= $n; $i++) {
        $sum += safeScale($i, $factor);
    }
    return $sum;
}

// OSR loop with cold exception branch inside the loop body
function sumPositive(array $xs): int {
    $sum = 0;
    $n = count($xs);
    for ($i = 0; $i < $n; $i++) {
        $v = $xs[$i];
        if ($v < 0) {
            throw new RangeException("negative at $i: $v");
        }
        $sum += $v;
    }
    return $sum;
}

// 1. Warm up Scanner::scanToken (both 0-arg omitted default and 1-arg explicit)
$s = new Scanner("   alpha   beta\tgamma\ndelta   ");
$tot = 0;
for ($i = 0; $i < 60; $i++) {
    $s->pos = 0;
    $tot += $s->scanToken();
    $tot += $s->scanToken(2);
    $tot += $s->scanToken(10);
}
var_dump($tot);

// Trigger cold guard deopt on compiled function — exception & trace must match PHP 8.5 byte-for-byte
try {
    $s->scanToken(-3);
} catch (InvalidArgumentException $e) {
    var_dump($e->getMessage(), $e->getLine());
}

// 2. Warm up switch + string prop + substr_count
$s2 = new Scanner("<div><p>hello</p><span>world</span></div>");
$score = 0;
for ($i = 0; $i < 60; $i++) {
    $score += $s2->scoreKind('tag') + $s2->scoreKind('word') + $s2->scoreKind('other');
}
var_dump($score);

try {
    $s2->scoreKind('bad');
} catch (RuntimeException $e) {
    var_dump($e->getMessage());
}

// 3. Inlined helper with cold deopt
$inlinedSum = 0;
for ($i = 0; $i < 20; $i++) {
    $inlinedSum += runInlinedCaller(50, 3);
}
var_dump($inlinedSum);

try {
    runInlinedCaller(50, 0);
} catch (DomainException $e) {
    var_dump($e->getMessage(), $e->getTrace()[0]['function']);
}

// 4. OSR loop with cold throw branch
$good = range(1, 200);
var_dump(sumPositive($good));
$bad = $good;
$bad[150] = -7;
try {
    sumPositive($bad);
} catch (RangeException $e) {
    var_dump($e->getMessage());
}

// 5. strspn/strcspn negative offsets + substr_count empty needle deopt
function spanEdge(string $s, string $m, int $off): int {
    return strspn($s, $m, $off) * 100 + strcspn($s, $m, $off);
}
$acc = 0;
for ($i = 0; $i < 40; $i++) {
    $acc += spanEdge("aaabbbccc", "ab", 0)
        + spanEdge("aaabbbccc", "bc", -6)
        + spanEdge("aaabbbccc", "a", -100)
        + spanEdge("aaabbbccc", "a", 50);
}
var_dump($acc);

function countNeedle(string $h, string $n): int {
    return substr_count($h, $n);
}
$cn = 0;
for ($i = 0; $i < 40; $i++) {
    $cn += countNeedle("ababa", "aba") + countNeedle("aaaaa", "a");
}
var_dump($cn);
try {
    countNeedle("abc", "");
} catch (ValueError $e) {
    var_dump($e->getMessage());
}
