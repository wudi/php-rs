<?php

class PeriodDate extends DateTime {}
class ImmutablePeriodDate extends DateTimeImmutable {}

class CustomDatePeriod extends DatePeriod
{
    public function getIterator(): Iterator
    {
        echo "custom iterator\n";
        return parent::getIterator();
    }
}

foreach ([new PeriodDate('2026-01-01 UTC'), new ImmutablePeriodDate('2026-01-01 UTC')] as $start) {
    foreach ([DatePeriod::class, CustomDatePeriod::class] as $class) {
        $period = new $class($start, new DateInterval('P1D'), 2);
        echo get_class($period->getStartDate()), "\n";
        foreach ($period as $key => $date) {
            printf("%d %s #%d %s\n", $key, get_class($date), spl_object_id($date), $date->format('Y-m-d'));
        }
        unset($date, $period);
    }
}

$bounded = new DatePeriod(
    new ImmutablePeriodDate('2026-01-01 UTC'),
    new DateInterval('P1D'),
    new DateTime('2026-01-03 UTC')
);
echo get_class($bounded->getEndDate()), "\n";
unset($bounded);

$period = new DatePeriod(new PeriodDate('2026-02-01 UTC'), new DateInterval('P1D'), 2);
$iterator = $period->getIterator();
$current = $iterator->current();
$weak = WeakReference::create($current);
unset($current);
var_dump($weak->get() !== null);
$current = $iterator->current();
var_dump($weak->get(), get_class($current), $current->format('Y-m-d'));
$weak = WeakReference::create($current);
unset($current);
$iterator->next();
var_dump($weak->get(), $iterator->current()->format('Y-m-d'));

$alternate = new class(new DateTime('2026-01-01 UTC'), new DateInterval('P1D'), 1) extends DatePeriod {
    public function getIterator(): Iterator
    {
        return new ArrayIterator([1, 2]);
    }
};
foreach ($alternate as &$value) {
    echo $value, "\n";
}
unset($value);

try {
    foreach ($period as &$value) {
    }
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
