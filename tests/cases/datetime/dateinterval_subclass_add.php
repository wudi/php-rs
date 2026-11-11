<?php
// Z_PARAM_OBJECT_OF_CLASS accepts any DateInterval subclass, not just the
// exact internal class. Carbon's CarbonInterval is the common case.
class MyInterval extends DateInterval {}
$d = new DateTime('2020-01-01 00:00:00');
$r = $d->add(new MyInterval('PT60S'));
var_dump($r === $d, $d->format('Y-m-d H:i:s'));

class MyDate extends DateTime {
    public function rawAdd(DateInterval $i): static {
        return parent::add($i);
    }
}
$m = new MyDate('2020-01-01 00:00:00');
$r = $m->rawAdd(new MyInterval('P1D'));
var_dump(get_class($r), $m->format('Y-m-d'));
