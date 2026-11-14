<?php
// requires: intl
foreach (['GMT', 'GMT+03:00', 'GMT-03:30', 'GMT-00:00:01'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach (['pt_PT', 'bn_IN', 'ar_EG', 'en-u-nu-arab', 'en@numbers=hanidec', 'en@numbers=bogus'] as $locale) {
        echo $zone->getDisplayName(false, IntlTimeZone::DISPLAY_SHORT_GMT, $locale), '|',
            $zone->getDisplayName(false, IntlTimeZone::DISPLAY_LONG_GMT, $locale), "\n";
    }
}
foreach (['+03:00', '-03:30', '+00:00'] as $offset) {
    $date = new DateTimeImmutable('2024-01-01 00:00:00' . $offset);
    $pattern = "'GMT+03:00' O OOOO zzzz XXX";
    echo IntlDateFormatter::formatObject($date, $pattern, 'pt_PT'), "\n";
    $formatter = new IntlDateFormatter('pt_PT', IntlDateFormatter::FULL, IntlDateFormatter::FULL,
        $date->getTimezone(), IntlDateFormatter::GREGORIAN, $pattern);
    echo $formatter->format($date), "\n";
}
