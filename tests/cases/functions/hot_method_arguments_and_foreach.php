<?php

final class HotArgumentWriter {
    public function write(string $key, int $value, HotArgumentReader $reader): string {
        return $key . $reader->offset($value);
    }
}

final class HotArgumentReader {
    public function offset(int $value): int {
        return $value + 1;
    }

    public function render(HotArgumentWriter $writer, array $values): string {
        $result = '';
        foreach ($values as $key => $value) {
            $result .= $writer->write((string) $key, $value, $this);
        }
        return $result;
    }

    public function sum(array $values): int {
        $result = 0;
        foreach ($values as $value) {
            $result += $value;
        }
        return $result;
    }

    public function repeat(string $value): string {
        $value .= $value;
        return $value;
    }
}

$reader = new HotArgumentReader();
$writer = new HotArgumentWriter();
$byRef = 5;
$values = ['first' => 1, 'hole' => 2, 7 => 3, 'last' => &$byRef];
unset($values['hole']);
for ($i = 0; $i < 500; $i++) {
    $render = $reader->render($writer, $values);
    $sum = $reader->sum($values);
    $repeated = $reader->repeat($render);
}
var_dump($render, $sum, $repeated);
$byRef = 10;
var_dump($reader->render($writer, $values), $reader->sum($values));
var_dump($reader->render($writer, [8, 9]), $reader->sum([8, 9]));

final class HotArrayProperties {
    public array $hooked = [1, 2] {
        set { $this->hooked = $value; }
    }
    public readonly array $readonly;

    public function __construct() {
        $this->readonly = [3, 4];
    }

    public function lastHooked(): int {
        return end($this->hooked);
    }

    public function lastReadonly(): int {
        return end($this->readonly);
    }
}

$properties = new HotArrayProperties();
$errors = [];
foreach (['lastHooked', 'lastReadonly'] as $method) {
    for ($i = 0; $i < 500; $i++) {
        try {
            $properties->$method();
        } catch (Error $error) {
            $errors[$error->getMessage()] = ($errors[$error->getMessage()] ?? 0) + 1;
        }
    }
}
var_dump($errors);

// Warm a call site on one final receiver, then enter the same method on its sibling.
class HotDispatchBase {
    public function dispatch(int $value): int {
        try {
            return $this->variant($value);
        } catch (Exception $error) {
            return -1;
        }
    }

    public function variant(int $value): int {
        return $value + 1;
    }

    private function compute(int $value): int {
        return $value + 10;
    }

    public function dispatchOther(object $receiver, int $value): int {
        try {
            return $receiver->compute($value);
        } catch (Exception $error) {
            return -1;
        }
    }
}

final class HotDispatchFirst extends HotDispatchBase {}
final class HotDispatchSecond extends HotDispatchBase {
    public function variant(int $value): int {
        return $value + 2;
    }

    public function compute(int $value): int {
        return $value + 20;
    }
}

class HotPublicFirst {
    public function compute(int $value): int {
        return $value + 30;
    }
}

class HotPublicSecond {
    public function compute(int $value): int {
        return $value + 40;
    }
}

$first = new HotDispatchFirst();
$second = new HotDispatchSecond();
$one = new HotPublicFirst();
$two = new HotPublicSecond();
for ($i = 0; $i < 100; $i++) {
    $first->dispatch($i);
    $first->dispatchOther($one, $i);
    $first->dispatchOther($two, $i);
}
var_dump($second->dispatch(1), $first->dispatchOther($second, 1));
var_dump($second->compute(1));

function hotObservedArguments(): array {
    return debug_backtrace()[1]['args'];
}

function hotOptionalArguments(int $value, int $default = 7): array {
    $value += 1;
    return hotObservedArguments();
}

function hotCallWithDefault(int $value): array {
    return hotOptionalArguments($value);
}

function hotCallWithExtra(Closure $callback, int $value): array {
    return $callback($value, 7, 9);
}

$callback = static function (int $value, int $default = 7): array {
    $value += 1;
    return hotObservedArguments();
};
$traces = [];
for ($i = 0; $i < 80; $i++) {
    $trace = [hotCallWithDefault(4), array_map($callback, [4]), hotCallWithExtra($callback, 4)];
    $key = json_encode($trace);
    $traces[$key] = ($traces[$key] ?? 0) + 1;
}
var_dump($traces);

function hotPathLookup(array $row, string $name): array {
    $path = explode('.', $name);
    $original = $path;
    $seen = [];
    foreach ($path as $index => $key) {
        unset($path[(string) $index]);
        $seen[] = $row[$key] ?? null;
    }
    $path[] = 'next';
    return [$original, $seen, $path];
}

foreach (['a', 'a.b', 'missing', '0'] as $name) {
    for ($i = 0; $i < 100; $i++) {
        $result = hotPathLookup(['a' => 3, 'b' => 4, 0 => 5], $name);
    }
    var_dump($result);
}

final class HotEventSource {
    public function notify(Closure $listener, string $event, int $id): array {
        return $listener($event, $id, $this);
    }
    public function twice(Closure $listener): array {
        return $listener($this, $this);
    }
}
$source = new HotEventSource();
$listener = static function ($event) {
    return [$event, func_num_args(), func_get_arg(1), get_class(func_get_arg(2))];
};
$byRef = static function (&$event, $id, $source) {
    $event .= '!';
    return [$event, $id, get_class($source)];
};
$pair = static fn($left, $right) => [$left === $right];
for ($i = 0; $i < 100; $i++) {
    $normal = $source->notify($listener, 'order', $i);
    $updated = $source->notify($byRef, 'order', $i);
    $same = $source->twice($pair);
}
var_dump($normal, $updated, $same);

function hotCheckedReturn($value): int { return $value; }
$caught = $after = 0;
for ($i = 0; $i < 100; $i++) {
    $value = $i % 2 ? [] : 1;
    try {
        hotCheckedReturn($value);
        ++$after;
    } catch (TypeError $e) {
        ++$caught;
    }
}
var_dump($caught, $after);

function hotUnsetArguments($first, $second = 12): array {
    unset($first);
    $second = 38;
    return hotObservedArguments();
}
$groups = [];
for ($i = 0; $i < 120; $i++) {
    $key = json_encode([hotUnsetArguments(11), hotUnsetArguments(11, 7)]);
    $groups[$key] = ($groups[$key] ?? 0) + 1;
}
var_dump($groups);
function observedFilterArguments() {
    return debug_backtrace(0, 2)[1]['args'];
}
$values = range(1000, 1199);
$filter = static function ($price) {
    if ($price === 1197) {
        echo json_encode(observedFilterArguments()), "\n";
    }
    if ($price === 1199) {
        throw new RuntimeException('stop');
    }
    return $price > 1100;
};
for ($i = 0; $i < 4; $i++) {
    try {
        array_filter($values, $filter, ARRAY_FILTER_USE_BOTH);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}

final class HotDelivery {
    public function send(Closure $listener, object $payload, string $topic) {
        return $listener($payload, $topic, $this);
    }
    public function __destruct() { echo "delivery released\n"; }
}
$delivery = new HotDelivery();
$receive = static function (stdClass $payload) {
    if ($payload->id === 120) {
        Fiber::suspend(func_get_arg(1));
        $args = hotObservedArguments();
        var_dump(count($args), $args[2] === func_get_arg(2), $args[1]);
        throw new LogicException('delivery stopped');
    }
    return $payload->id;
};
for ($i = 0; $i < 120; ++$i) {
    $delivery->send($receive, (object)['id' => $i], "queue-$i");
}
$pending = new Fiber(static function ($sender) use ($receive) {
    $sender->send($receive, (object)['id' => 120], 'queue-' . 120);
});
var_dump($pending->start($delivery));
unset($delivery);
try {
    $pending->resume();
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
unset($pending);
