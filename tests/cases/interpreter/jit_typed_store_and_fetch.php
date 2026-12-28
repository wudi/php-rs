<?php
declare(strict_types=1);

interface Label {}
class Token implements Label {
    public static int $released = 0;
    public ?self $link = null;
    public function __construct(public int $id) {}
    public function __destruct() { ++self::$released; }
}
class Sink {
    public int|Label|null $item = null;
    public function put(int|string|object|null $value): static {
        $this->item = $value;
        return $this;
    }
}
class OffsetSink extends Sink {
    public function put(int|string|object|null $value): static {
        $this->item = $value + 1;
        return $this;
    }
}
function store($sink, $value) {
    return $sink->put($value);
}

$sink = new Sink;
for ($i = 0; $i < 120; ++$i) {
    $same = store($sink, $i);
}
var_dump($same === $sink, $sink->item);
// The parameter admits both of these, but the property rejects them.
foreach (['42', new stdClass, false] as $bad) {
    try {
        store($sink, $bad);
    } catch (TypeError $e) {
        var_dump(get_debug_type($bad), $sink->item);
    }
}
var_dump(store(new OffsetSink, 9)->item, store($sink, null)->item);
$token = new Token(7);
$token->link = $token;
$weak = WeakReference::create($token);
var_dump(store($sink, $token)->item === $token);
$alias =& $sink->item;
store($sink, 8);
var_dump($alias);

function collectRows($rows, $suffix) {
    $result = '';
    foreach ($rows as [$prefix, $name]) {
        $result .= $prefix . $name . $suffix;
    }
    return $result;
}
function collectWithCopy($rows, $n) {
    return collectRows($rows, '-' . $n);
}

$rows = [
    'first long string key' => ['a long string prefix', 'a long string value'],
    4 => [0, 1],
    'last long string key' => [null, false],
];
$copy = $rows;
$cursor = new ArrayIterator($rows);
for ($i = 0; $i < 120; ++$i) {
    $result = collectWithCopy($i % 2 ? $cursor : $rows, $i);
}
var_dump($result, $cursor->valid());
$rows[4][1] =& $alias;
unset($rows['first long string key']);
$alias = 12;
var_dump(collectWithCopy($rows, 1), collectWithCopy($copy, 2));

function bindKeys($rows, $fail) {
    $text = '';
    foreach ($rows as $key => $row) {
        if ($fail && $key === 4) {
            throw new RuntimeException($text);
        }
        $text .= $key . $row[1];
    }
    return $text;
}
for ($i = 0; $i < 120; ++$i) {
    $keys = bindKeys($i % 2 ? $cursor : $copy, false);
}
try {
    bindKeys($cursor, true);
} catch (RuntimeException $e) {
    var_dump($e->getMessage(), $cursor->key(), $keys);
}
unset($token);
gc_collect_cycles();
var_dump($weak->get(), Token::$released);
