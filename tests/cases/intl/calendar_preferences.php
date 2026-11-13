<?php
foreach ([
    'th_TH', 'th__FOO', 'th_TH.UTF-8', 'th@rg=irth', 'th@sd=irth',
    'th_TH@sd=irth', 'th-u-rg-irzzzz', 'th-u-sd-irth', 'th@rg=zzzzzz',
    'th@rg=USé', 'th@sd=IRt u', 'th@rg=irth;bad', 'th@legacy', "fa\0foo",
] as $locale) {
    foreach ([true, false] as $common) {
        $values = IntlCalendar::getKeywordValuesForLocale('ignored', $locale, $common);
        var_dump($values === false ? false : implode(' ', iterator_to_array($values)));
        var_dump(intl_get_error_code());
    }
}
