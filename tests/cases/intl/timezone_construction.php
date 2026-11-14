<?php
// requires: intl
foreach (['US/Pacific', 'Etc/Unknown', 'utc', "UTC\0", 'GMT+0', 'GMT+00',
    'gmt+٠٣', 'GMT+𝟙', 'GMT-23:59:59'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    $copy = clone $zone;
    var_dump($copy->getID(), $copy->getRawOffset(), $copy->getDSTSavings(),
        $copy == $zone, $copy->hasSameRules($zone));
    if (str_starts_with($copy->getID(), 'GMT')) {
        var_dump($copy->toDateTimeZone()->getName());
    }
}
