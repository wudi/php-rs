<?php
// requires: intl

function weekendSchedule(IntlCalendar $calendar): array
{
    $schedule = [];
    foreach (range(1, 7) as $day) {
        $schedule[] = [
            $calendar->getDayOfWeekType($day),
            $calendar->getWeekendTransition($day),
            $calendar->getErrorCode(),
        ];
    }
    return $schedule;
}

foreach (['en_US', 'ar_SA', 'fa', 'hi_IN', 'en-US-u-rg-afzzzz', 'en@sd=afx', 'und_YD'] as $locale) {
    $calendar = IntlCalendar::createInstance('America/Los_Angeles', $locale);
    $formatter = new IntlDateFormatter('en_US', 0, 0, null, $calendar);
    echo json_encode(weekendSchedule((clone $formatter)->getCalendarObject())), "\n";

    $calendar->setTime(0);
    var_dump($calendar->isWeekend(), $calendar->isWeekend(86_400_000), $calendar->getTime());
}

$formatter->setCalendar(IntlCalendar::createInstance('UTC', 'und_AF'));
echo json_encode(weekendSchedule($formatter->getCalendarObject())), "\n";
$formatter->setCalendar(IntlDateFormatter::GREGORIAN);
echo json_encode(weekendSchedule($formatter->getCalendarObject())), "\n";
