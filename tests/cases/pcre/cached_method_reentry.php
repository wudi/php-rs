<?php
// Warm the same method and pattern sites, then reenter them from a
// replacement callback while the outer match still owns its offsets.
class MatchReader {
    private const PATTERN = '~(*NO_JIT)(?<word>[a-z]+)([0-9]+)?~';

    private function read(string $text, &$matches): int|false {
        return preg_match(self::PATTERN, $text, $matches, PREG_OFFSET_CAPTURE);
    }

    public function run(string $text, &$matches): int|false {
        return $this->read(trim($text), $matches);
    }

    public function replace(array $outer): string {
        $this->run(' inner42 ', $inner);
        if ($outer['word'] === 'stop') {
            throw new RuntimeException($inner['word'][0]);
        }
        return $outer['word'] . ':' . $inner[2][1];
    }

    public function convert(string $input): string {
        return preg_replace_callback(self::PATTERN, [$this, 'replace'], $input);
    }
}

$reader = new MatchReader;
$alias =& $matches;
for ($i = 0; $i < 150; ++$i) {
    $reader->run(' item23 ', $matches);
}
var_dump($alias, $reader->convert('a1 bb c3'));
try {
    $reader->convert('stop');
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
$original = ini_get('pcre.backtrack_limit');
foreach (['1', $original, '1', $original] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump($reader->run(' final5 ', $matches), preg_last_error(), $alias);
}
