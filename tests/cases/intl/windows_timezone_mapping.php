<?php
foreach ([
    ['Pacific Standard Time', 'CA'],
    ['Romance Standard Time', 'BE'],
    ['Romance Standard Time', 'be'],
    ['Romance Standard Time', "BE\0ignored"],
    ["Romance Standard Time\0ignored", 'BE'],
    ['India Standard Time', null],
    ['unknown', null],
    ["\xff", null],
] as [$name, $region]) {
    var_dump(IntlTimeZone::getIDForWindowsID($name, $region), intl_get_error_code());
}

foreach ([
    "America/New_York\0suffix", "US/Eastern", "America/New_York\0suffix",
    "America/New_York", "America/New_York\0suffix",
    'Asia/Kolkata', 'GMT+0', 'GMT+00:00', 'utc', "\xff",
] as $zone) {
    var_dump(IntlTimeZone::getWindowsID($zone), intl_get_error_code(), intl_get_error_message());
}
