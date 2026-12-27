<?php
declare(strict_types=1);

class CaptureBase {
    public string $text = 'base';

    public function make(&$count, &$last, array $snapshot): Closure {
        $suffix = '!';
        $reader = $this;
        return static function (int $n) use (&$count, &$last, $snapshot, $suffix, $reader) {
            $count += $n;
            $last = $reader->text . $suffix;
            return [static::class, $snapshot[0], $count, $last];
        };
    }
}
class CaptureChild extends CaptureBase {
    public string $text {
        get {
            if ($this->fail) throw new RuntimeException('hook');
            return 'child';
        }
    }
    public bool $fail = false;
}

$a = new CaptureBase;
$b = new CaptureChild;
$count = 0;
$last = null;
$data = ['before'];
$first = $a->make($count, $last, $data);
$second = $b->make($count, $last, $data);
$data[0] = 'after';
for ($i = 0; $i < 200; ++$i) {
    $r = ($i % 2 ? $first : $second)(1);
}
var_dump($r, $second(3), $last);
$b->fail = true;
try { $second(5); } catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
try { $first('6'); } catch (TypeError $e) { echo "strict\n"; }
var_dump($count, $last);

function makeArrow($x, $y) {
    return static fn() => [$x, $absent ?? $y, $y];
}
$arrow = makeArrow(1, 2);
for ($i = 0; $i < 100; ++$i) $result = $arrow();
var_dump($result);

$holder = new stdClass;
$weak = WeakReference::create($holder);
$holder->run = static function () use ($holder, &$count, $data) {
    static $step = 0;
    $holder->saved = [$count, $data[0]];
    return ++$step;
};
for ($i = 0; $i < 100; ++$i) $step = ($holder->run)();
var_dump($step, $holder->saved);
unset($holder);
gc_collect_cycles();
var_dump($weak->get() === null);
