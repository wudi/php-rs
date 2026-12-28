<?php
class SlotOwner {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        if ($this->name === 'throw') throw new RuntimeException('cleanup');
    }
}

function makeRow($name) {
    return ['owner' => new SlotOwner($name)];
}

function nestedRead($name) {
    $first = isset(makeRow('first')['owner']);
    $second = isset(makeRow($name)['owner']);
    return $first && $second;
}

function mutateCopy($text, $packed, $sparse, $alias, $again, &$ref) {
    $packed[] = $text;
    unset($sparse[8]);
    $sparse['new'] = $ref;
    $sparse[0] = ++$ref;
    var_dump($packed, $sparse, $alias === $again);
}

function runCleanup($name) {
    $text = str_repeat('ab', 3);
    $packed = [$text, 'x'];
    $ref = 10;
    $sparse = [0 => &$ref, 8 => 'hole', 99 => $text];
    $owner = new SlotOwner('shared');
    mutateCopy($text, $packed, $sparse, $owner, $owner, $ref);
    var_dump($packed, $sparse, $ref);
    try {
        var_dump(nestedRead($name));
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    } finally {
        echo "finally\n";
    }
}

runCleanup('throw');
runCleanup('last');
