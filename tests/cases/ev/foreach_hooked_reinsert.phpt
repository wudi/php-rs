--TEST--
Hooked Ev foreach follows dynamic bucket changes after each iteration body
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class HookedQueueTimer extends EvTimer {
    public int $counter = 7 { &get { return $this->counter; } }
}

foreach ([false, true] as $byRef) {
    foreach (['current', 'next', 'tail', 'append-before-delete', 'delete-suffix', 'declared'] as $case) {
        $timer = new HookedQueueTimer(30, 0, static function (): void {});
        $timer->first = 1;
        $timer->second = 2;
        $timer->third = 3;
        $seen = [];
        $changed = false;
        $visit = static function (string $key) use ($timer, $case, &$seen, &$changed): void {
            if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
                $seen[] = "$key=" . $timer->$key;
            }
            $trigger = match ($case) {
                'tail', 'append-before-delete' => 'third',
                'delete-suffix' => 'second',
                'declared' => 'counter',
                default => 'first',
            };
            if ($changed || $key !== $trigger) {
                return;
            }
            $changed = true;
            if ($case === 'append-before-delete') {
                $timer->fourth = 4;
            }
            if ($case === 'delete-suffix') {
                unset($timer->second, $timer->third);
                $timer->second = 9;
                $timer->third = 8;
            } else {
                $target = in_array($case, ['next', 'declared'], true) ? 'second' : $trigger;
                unset($timer->$target);
                $timer->$target = 9;
            }
            if ($case !== 'append-before-delete') {
                $timer->fourth = 4;
            }
        };
        if ($byRef) {
            foreach ($timer as $key => &$value) {
                $visit($key);
            }
            unset($value);
        } else {
            foreach ($timer as $key => $value) {
                $visit($key);
            }
        }
        echo $case, ': ', implode(',', $seen), "\n";
    }
}
?>
--EXPECT--
current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
tail: first=1,second=2,third=3,fourth=4
append-before-delete: first=1,second=2,third=3,fourth=4,third=9
delete-suffix: first=1,second=2,third=8,fourth=4
declared: first=1,third=3,second=9,fourth=4
current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
tail: first=1,second=2,third=3,fourth=4
append-before-delete: first=1,second=2,third=3,fourth=4,third=9
delete-suffix: first=1,second=2,third=8,fourth=4
declared: first=1,third=3,second=9,fourth=4
