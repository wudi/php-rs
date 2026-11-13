<?php
$formatter = new IntlDateFormatter('en_US', IntlDateFormatter::NONE, IntlDateFormatter::NONE, 'UTC', IntlDateFormatter::GREGORIAN, 'yyyy-MM-dd');
foreach (['parse', 'localtime', 'parseToCalendar'] as $method) {
    foreach ([4, 1, -1, -2, 99] as $offset) {
        var_dump($formatter->$method("😀2017-xx-12", $offset), $offset, intl_get_error_code());
    }
}
