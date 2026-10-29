<?php
// requires: gettext

// ---- argument checks, in the order gettext.c performs them
function tryit(string $label, callable $f) {
    try {
        $f();
        echo "$label: no error\n";
    } catch (Throwable $e) {
        echo $label, ': ', get_class($e), ': ', $e->getMessage(), "\n";
    }
}

$long = str_repeat('C', 5000);
$ok = 'domain';

tryit('gettext too long', fn() => gettext($long));
tryit('_ too long', fn() => _($long));
tryit('dgettext domain', fn() => dgettext($long, 'msgid'));
tryit('dgettext msgid', fn() => dgettext($ok, $long));
tryit('dcgettext domain', fn() => dcgettext($long, 'msgid', LC_MESSAGES));
tryit('dcgettext msgid', fn() => dcgettext($ok, $long, LC_MESSAGES));
tryit('dcgettext LC_ALL', fn() => dcgettext($ok, 'msgid', LC_ALL));
tryit('ngettext singular', fn() => ngettext($long, 'plural', 1));
tryit('ngettext plural', fn() => ngettext('singular', $long, 1));
tryit('dngettext domain', fn() => dngettext($long, 's', 'p', 1));
tryit('dngettext singular', fn() => dngettext($ok, $long, 'p', 1));
tryit('dngettext plural', fn() => dngettext($ok, 's', $long, 1));
tryit('dcngettext domain', fn() => dcngettext($long, 's', 'p', 1, LC_MESSAGES));
tryit('dcngettext singular', fn() => dcngettext($ok, $long, 'p', 1, LC_MESSAGES));
tryit('dcngettext plural', fn() => dcngettext($ok, 's', $long, 1, LC_MESSAGES));
tryit('dcngettext LC_ALL', fn() => dcngettext($ok, 's', 'p', 1, LC_ALL));
tryit('textdomain too long', fn() => textdomain($long));
tryit('textdomain zero', fn() => textdomain('0'));
tryit('textdomain empty', fn() => textdomain(''));
tryit('bindtextdomain too long', fn() => bindtextdomain($long, '.'));
tryit('bindtextdomain empty', fn() => bindtextdomain('', '.'));
tryit('bindtextdomain null byte', fn() => bindtextdomain("do\0main", '.'));
tryit('bind_textdomain_codeset too long', fn() => bind_textdomain_codeset($long));
tryit('bind_textdomain_codeset empty', fn() => bind_textdomain_codeset('', 'UTF-8'));
tryit('bind_textdomain_codeset false', fn() => bind_textdomain_codeset(false, false));

// ---- 1024 / 4096 are the boundaries, not off-by-one
tryit('domain 1024 ok', fn() => bindtextdomain(str_repeat('d', 1024), '.'));
tryit('domain 1025', fn() => bindtextdomain(str_repeat('d', 1025), '.'));
tryit('msgid 4096 ok', fn() => gettext(str_repeat('m', 4096)));
tryit('msgid 4097', fn() => gettext(str_repeat('m', 4097)));

// ---- arity
tryit('gettext no args', fn() => gettext());
tryit('dgettext one arg', fn() => dgettext('domain'));
tryit('dcngettext four args', fn() => dcngettext('d', 's', 'p', 1));
tryit('textdomain two args', fn() => textdomain('a', 'b'));

// ---- weak-mode coercion of scalars
var_dump(gettext(123), _(1.0), textdomain(null));
