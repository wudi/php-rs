--TEST--
Active Ev property walks visit deleted and reinserted fields in their new positions
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class QueueMonitor extends EvTimer {}

foreach (['current', 'next', 'last', 'nested'] as $case) {
    $timer = new QueueMonitor(30, 0, static function (): void {});
    $timer->first = 1;
    $timer->second = 2;
    $timer->third = 3;
    $changed = false;
    $seen = [];
    array_walk($timer, static function (mixed &$value, string $key) use ($timer, $case, &$changed, &$seen): void {
        if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
            $seen[] = "$key=$value";
        }
        if ($changed || $key !== ($case === 'last' ? 'third' : 'first')) {
            return;
        }
        $changed = true;
        if ($case === 'nested') {
            $nestedChanged = false;
            $nested = [];
            array_walk($timer, static function (mixed &$value, string $key) use ($timer, &$nestedChanged, &$nested): void {
                if (in_array($key, ['first', 'second', 'third'], true)) {
                    $nested[] = "$key=$value";
                }
                if ($key === 'second' && !$nestedChanged) {
                    $nestedChanged = true;
                    unset($timer->second);
                    $timer->second = 9;
                }
            });
            echo 'inner walk: ', implode(',', $nested), "\n";
            return;
        }
        $target = $case === 'next' ? 'second' : $key;
        unset($timer->$target);
        $timer->$target = 9;
        $timer->fourth = 4;
    });
    echo $case, ': ', implode(',', $seen), "\n";
}
?>
--EXPECT--
current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
last: first=1,second=2,third=3,third=9,fourth=4
inner walk: first=1,second=2,third=3,second=9
nested: first=1,third=3,second=9
