<?php

function delegatePeriod(Traversable $period): Generator
{
    yield from $period;
}

$start = new DateTime('2026-01-01 UTC');
$interval = new DateInterval('P1D');
$period = new DatePeriod($start, $interval, 2);
$generator = delegatePeriod($period);
foreach ($generator as $key => $date) {
    printf("%d %d %s\n", $key, spl_object_id($date), $date->format('Y-m-d'));
}
unset($date);

$second = new DatePeriod($start, $interval, 2);
echo implode(' ', array_map('spl_object_id', iterator_to_array($second))), "\n";

$aggregate = new class($period) implements IteratorAggregate {
    public function __construct(private DatePeriod $period) {}

    public function getIterator(): Traversable
    {
        return $this->period;
    }
};
foreach ($aggregate as $key => $date) {
    printf("%d %d %s\n", $key, spl_object_id($date), $date->format('Y-m-d'));
}

$override = new class(new DateTime('2026-01-01 UTC'), new DateInterval('P1D'), 1) extends DatePeriod {
    public function getIterator(): Iterator
    {
        return new ArrayIterator(['key' => 'override']);
    }
};
var_dump(iterator_to_array(delegatePeriod($override)));
var_dump(iterator_to_array($override));

$generated = iterator_to_array(delegatePeriod($period));
var_dump(array_map(static fn(DateTime $date) => $date->format('Y-m-d'), $generated));
var_dump(count(array_unique(array_map('spl_object_id', $generated))));
