<?php
// requires: intl
putenv('TZ=XXX3');
$zone = IntlTimeZone::createDefault();
$copy = clone $zone;
var_dump($zone, $copy == $zone, $copy->getRawOffset(), $copy->getDSTSavings(),
    $copy->useDaylightTime(), $copy->hasSameRules(IntlTimeZone::createTimeZone('GMT-03:00')));
var_dump($copy->getOffset(0, false, $raw, $dst), $raw, $dst);
foreach (range(1, 8) as $style) {
    echo $copy->getDisplayName(false, $style, 'en'), '|',
        $copy->getDisplayName(true, $style, 'pt_PT'), "\n";
}
putenv('TZ=Asia/Tokyo');
var_dump(IntlTimeZone::createDefault()->getID());
