<?php
final class ReleaseMarker {
    public static string $log = '';
    public function __construct(public string $tag) {}
    public function __destruct() {
        self::$log .= $this->tag;
        if ($this->tag === '!') throw new RuntimeException('destructor');
    }
}

final class MixedFrame {
    public function retire($text, $copy, $rows, $alias, &$shared, $mode) {
        $first = new ReleaseMarker('a');
        $inner = [$text, $rows, new ReleaseMarker('b')];
        $last = new ReleaseMarker($mode === 2 ? '!' : 'c');
        $shared[] = $first;
        $alias[] = $copy;
        if ($mode === 1) throw new RuntimeException('body');
        return [$inner[0], count($rows), count($alias)];
    }

    public function run($mode) {
        $text = str_repeat('x', 9);
        $rows = [$text, new ReleaseMarker('d')];
        $shared = [];
        try {
            $result = $this->retire($text, $text, $rows, $rows, $shared, $mode);
            $status = implode('/', $result);
        } catch (RuntimeException $e) {
            $status = $e->getMessage();
            unset($e);
        }
        ReleaseMarker::$log .= '/';
        unset($shared, $rows);
        return $status;
    }
}

$frame = new MixedFrame();
for ($i = 0; $i < 100; ++$i) $frame->run(0);
foreach ([0, 1, 2, 0] as $mode) {
    ReleaseMarker::$log = '';
    $status = $frame->run($mode);
    echo $status, ' ', ReleaseMarker::$log, "\n";
}
