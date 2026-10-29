<?php
// requires: gettext

// The catalogs under locale/ are the compact MO files from php-src's
// ext/gettext/tests/locale, so the reference reports the same translations.
// setlocale must succeed for a domain to resolve; the suite's
// en_US.UTF-8 catalog is the one this machine has (macOS ships no fi_FI).
if (!setlocale(LC_ALL, 'en_US.UTF-8')) {
    echo "skip: no en_US.UTF-8 locale\n";
    return;
}
putenv('LC_ALL=en_US.UTF-8');
putenv('LC_MESSAGES=en_US.UTF-8');

// a failed chdir would make every bindtextdomain() below resolve elsewhere
var_dump(chdir(__DIR__));
var_dump(bindtextdomain('messages', './locale'));
var_dump(bindtextdomain('dngettextTest', './locale'));
var_dump(bindtextdomain('dgettextTest', './locale'));
var_dump(bindtextdomain('dgettextTest_switch', './locale'));

// ---- textdomain() returns the domain it set, even when it does not exist
var_dump(textdomain('messages'));
var_dump(gettext('Basic test'));
var_dump(_('Basic test'));
var_dump(gettext('no such message'));

var_dump(textdomain('dgettextTest'));
var_dump(dgettext('dgettextTest_switch', 'item'));
// dgettext() must not disturb the current domain
var_dump(gettext('item'));

// ---- d* functions ignore the default domain
var_dump(dgettext('dngettextTest', 'item'));

// ---- plural forms
var_dump(ngettext('item', 'items', 1));
var_dump(ngettext('item', 'items', 2));
var_dump(ngettext('item', 'items', 0));
var_dump(dngettext('dngettextTest', 'item', 'items', 1));
var_dump(dngettext('dngettextTest', 'item', 'items', 2));

// ---- categories: this catalog translates only LC_MESSAGES, so LC_CTYPE
// answers with the msgid unchanged
var_dump(dcgettext('dgettextTest', 'item', LC_MESSAGES));
var_dump(dcgettext('dgettextTest', 'item', LC_CTYPE));
var_dump(dcngettext('dngettextTest', 'item', 'items', 1, LC_MESSAGES));
var_dump(dcngettext('dngettextTest', 'item', 'items', 2, LC_MESSAGES));

// ---- bindtextdomain() return values
var_dump(bindtextdomain('messages', null));
var_dump(bindtextdomain('messages', './locale'));
var_dump(bindtextdomain('example.org', 'no-such-directory'));
var_dump(bindtextdomain('example.org', '.'));
// "" and "0" both mean the current directory
var_dump(bindtextdomain('messages', '') === getcwd());
var_dump(bindtextdomain('messages', '0') === getcwd());

// ---- bind_textdomain_codeset()
var_dump(bind_textdomain_codeset('messages', 'UTF-8'));
var_dump(bind_textdomain_codeset('messages', null));

// ---- an unknown domain answers with its input
var_dump(dgettext('no_such_domain', 'Basic test'));

setlocale(LC_ALL, 'C');
