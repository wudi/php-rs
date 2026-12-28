<?php
declare(strict_types=1);

class Token {
    function __construct(public string $text) {}
    function text(): string { return $this->text; }
}
class ChangedToken extends Token {
    function text(): string { throw new RuntimeException($this->text); }
}

function letters(string $s): bool {
    return preg_match('/^[a-z]+$/Du', $s) === 1;
}
function classify(mixed $value): string {
    if ($value instanceof Token) $value = $value->text();
    if (!is_string($value)) return 'other';
    return letters($value) ? 'letters' : 'invalid';
}
function scanTokens(ArrayIterator $tokens, &$key, $link): array {
    static $calls = 0;
    ++$calls;
    if ($link) $k =& $key;
    $seen = [];
    foreach ($tokens as $k => $token) {
        $text = $token->text();
        $seen[$k] = classify($text);
    }
    return $seen;
}

$item = new Token('word');
$tokens = new ArrayIterator(['a' => $item, 'b' => &$item, 4 => $item]);
for ($i = 0; $i < 160; ++$i) {
    $seen = scanTokens($tokens, $key, false);
    $types = array_map('classify', [$item, '321', null, 'word']);
}
var_dump($seen, $types);
$item = new ChangedToken('stop');
try {
    scanTokens($tokens, $key, true);
} catch (RuntimeException $e) {
    var_dump($key, $e->getMessage());
}
unset($tokens['b']);
var_dump(scanTokens($tokens, $key, true), $key);
var_dump(array_map('classify', ["\xff"]), preg_last_error());
var_dump(array_map('classify', ['ok']), preg_last_error());
try {
    array_map('classify', ['ok', $item, 'never']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(array_filter([1, 2, 3], static fn() => func_num_args() === 1));
