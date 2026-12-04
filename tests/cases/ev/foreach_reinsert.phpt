--TEST--
Plain Ev foreach follows reinserted property slots and preserves string keys
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class QueueTimer extends EvTimer {}

foreach ([false, true] as $byRef) {
    foreach (['current', 'next', 'last'] as $case) {
        $timer = new QueueTimer(30, 0, static function (): void {});
        $timer->first = 1;
        $timer->second = 2;
        $timer->third = 3;
        $seen = [];
        $changed = false;
        $visit = static function (string $key, mixed &$value) use ($timer, $case, &$seen, &$changed): void {
            if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
                $seen[] = "$key=$value";
            }
            if (!$changed && $key === ($case === 'last' ? 'third' : 'first')) {
                $changed = true;
                $target = $case === 'next' ? 'second' : $key;
                unset($timer->$target);
                $timer->$target = 9;
                $timer->fourth = 4;
            }
            if ($key === 'fourth') {
                $value *= 10;
            }
        };
        if ($byRef) {
            foreach ($timer as $key => &$value) {
                $visit($key, $value);
            }
            unset($value);
        } else {
            foreach ($timer as $key => $value) {
                $visit($key, $value);
            }
        }
        echo $case, ': ', implode(',', $seen), ' fourth=', $timer->fourth, "\n";
    }
}

$timer = new QueueTimer(30, 0, static function (): void {});
$timer->{'5'} = 7;
foreach ($timer as $key => $value) {
    if ($key == '5') {
        var_dump($key, $value);
    }
}
foreach ($timer as $key => &$value) {
    if ($key == '5') {
        var_dump($key);
        $value = 9;
    }
}
unset($value);
var_dump($timer->{'5'});
?>
--EXPECT--
current: first=1,second=2,third=3,first=9,fourth=4 fourth=4
next: first=1,third=3,second=9,fourth=4 fourth=4
last: first=1,second=2,third=3,third=9,fourth=4 fourth=4
current: first=1,second=2,third=3,first=9,fourth=4 fourth=40
next: first=1,third=3,second=9,fourth=4 fourth=40
last: first=1,second=2,third=3,third=9,fourth=4 fourth=40
string(1) "5"
int(7)
string(1) "5"
int(9)
