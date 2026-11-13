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
