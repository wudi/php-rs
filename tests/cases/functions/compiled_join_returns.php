<?php
declare(strict_types=1);

class Joiner {
    public function __construct(private string $glue) {}

    public function render(array $parts): string {
        return $this->join($parts);
    }

    private function join(array $parts): string {
        return implode($this->glue, $parts);
    }
}

class Fragment {
    public function __construct(private Joiner $joiner) {}

    public function __toString(): string {
        return $this->joiner->render(['x', '', 'y']);
    }

    public function __destruct() {
        echo bin2hex($this->joiner->render(['drop', '', 'last'])), "\n";
    }
}

foreach (['', "\0", "\xff:"] as $separator) {
    $joiner = new Joiner($separator);
    for ($i = 0; $i < 150; ++$i) {
        $joiner->render(['left', (string)$i, 'right']);
    }
    foreach ([127, 128, 129] as $prefix) {
        $head = str_repeat('a', $prefix - 2 * strlen($separator));
        $parts = ['start' => $head, 2 => 'gone', 4 => '', 'last' => str_repeat("\0b", 100)];
        unset($parts[2]);
        echo bin2hex($joiner->render($parts, 42)), "\n";
    }
    var_dump($joiner->render(['', '', '']));
    $result = $joiner->render(['a', new Fragment($joiner), 'b']);
    echo bin2hex($result), "\n";
    try {
        $joiner->render(['a', new stdClass, 'b']);
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
    echo bin2hex($joiner->render(['after', '', 'error'])), "\n";
}
