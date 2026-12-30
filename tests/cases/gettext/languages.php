<?php
// requires: gettext
if (!setlocale(LC_ALL, 'en_US.UTF-8', 'C.UTF-8')) {
    echo "skip: no UTF-8 locale\n";
    return;
}
putenv('LC_ALL=en_US.UTF-8');
bindtextdomain('domain', __DIR__ . '/locale/switch');
bindtextdomain('dngettextTest', __DIR__ . '/locale');
foreach (['de_DE.UTF-8', 'zz:fr_FR', 'C:de_DE', 'en_US.UTF-8:fr_FR'] as $languages) {
    putenv("LANGUAGE=$languages");
    textdomain('domain');
    var_dump(_('hello'));
    var_dump(dcgettext('dngettextTest', 'item', LC_CTYPE));
    var_dump(dcngettext('dngettextTest', 'item', 'items', 2, LC_MESSAGES));
}
