<?php
// Keep the same three arguments while varying the listener's arity.
final class Tick {
    public function __construct(public int $value) {}
}
function dispatchTick(Tick $event, array $listeners, string $name, Tick $sender): void {
    foreach ($listeners as $listener) {
        $listener($event, $name, $sender);
    }
}
$one = static function (Tick $event) { ++$event->value; };
$two = static function (Tick $event, $name) { ++$event->value; };
$three = static function (Tick $event, $name, $sender) { ++$event->value; };
$listeners = match ($argv[1]) {
    'extra' => [$one, $one, $one],
    'exact' => [$three, $three, $three],
    'mixed' => [$one, $two, $three],
};
$event = new Tick(0);
$sender = new Tick(33);
$n = 120000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) dispatchTick($event, $listeners, 'test', $sender);
$ns = (hrtime(true) - $start) / $n;
echo $event->value, '/', $sender->value, ' ', $ns, "\n";
