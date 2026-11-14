<?php
// requires: intl
foreach (['Etc/Unknown', 'invalid', 'GMT+1:23:45', 'GMT-03:00', 'GMT-00:00:01', 'GMT+23:59:59'] as $id) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach (['en', 'pt_PT', 'ar_EG', 'am_ET', 'en-u-nu-hanidec', 'en@numbers=bogus'] as $locale) {
        foreach (range(1, 8) as $style) {
            var_dump($zone->getDisplayName(false, $style, $locale), $zone->getDisplayName(true, $style, $locale));
        }
    }
}
