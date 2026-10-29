<?php
// requires: gettext

// ---- the domain's charset is converted by libintl, not by us
$locale = __DIR__ . '/locale';
if (!setlocale(LC_ALL, 'fi_FI')) {
    echo "skip: no fi_FI locale\n";
    return;
}
putenv('LC_ALL=fi_FI');
setlocale(LC_ALL, 'fi_FI');
var_dump(bindtextdomain('messages', $locale));
var_dump(textdomain('messages'));
var_dump(gettext('Basic test'));
var_dump(bind_textdomain_codeset('messages', 'UTF-8'));
var_dump(gettext('Basic test'));

// ---- switching locale inside one script re-reads the catalog (bug #66267);
// the 66265 tree has one catalog per locale
$switch = __DIR__ . '/locale/switch';
if (is_dir($switch) && setlocale(LC_ALL, 'fr_FR') && setlocale(LC_ALL, 'de_DE')) {
    foreach (['de_DE', 'fr_FR', 'en_US'] as $l) {
        putenv("LC_ALL=$l");
        setlocale(LC_ALL, $l);
        bindtextdomain('domain', $switch);
        textdomain('domain');
        echo $l, '=', _('hello'), "\n";
    }
}

setlocale(LC_ALL, 'C');
