<?php
// The per-module INI table of phpinfo(INFO_MODULES): the "Directive => Local
// Value => Master Value" header, the displayer each directive registered
// (`zend_ini_boolean_displayer_cb`, `display_errors_mode`,
// `php_ini_color_displayer_cb`, `display_link_numbers`), and that a module
// prints no table when it registered no directive.
ob_start();
phpinfo(INFO_MODULES);
$m = ob_get_clean();

// one section header per module php-rs implements, in the reference's order
foreach (['bcmath', 'bz2', 'calendar', 'Core', 'ctype', 'curl', 'date', 'exif',
          'fileinfo', 'filter', 'gd', 'gettext', 'gmp', 'hash', 'iconv', 'json',
          'mbstring', 'openssl', 'pcntl', 'pcre', 'PDO', 'pdo_dblib', 'pdo_mysql',
          'pdo_pgsql', 'pdo_sqlite', 'posix', 'random', 'readline', 'Reflection',
          'session', 'sockets', 'sodium', 'SPL', 'sqlite3', 'standard', 'tokenizer',
          'uri', 'xml', 'zip', 'zlib'] as $mod) {
    if (!str_contains($m, "\n\n$mod\n\n")) {
        echo "missing section $mod\n";
    }
}

// boolean displayer
var_dump(str_contains($m, "pcre.jit => On => On\n"));
// display_link_numbers
var_dump(str_contains($m, "session.sid_length => 32 => 32\n"));
// no value
var_dump(str_contains($m, "auto_append_file => no value => no value\n"));
// colour displayer wraps the value in a span (zend_uv.html_errors is set at
// startup and never changed)
var_dump(str_contains($m, "highlight.string => <span style=\"color: #DD0000\">#DD0000</span>"));
// a value with an HTML-escaped ampersand still prints raw in text mode
var_dump(str_contains($m, "arg_separator.output => & => &\n"));

// php.ini runtime changes show in the Local Value column only
ini_set('precision', '7');
ob_start();
phpinfo(INFO_CONFIGURATION);
$core = ob_get_clean();
var_dump(str_contains($core, "\nprecision => 7 => 14\n"));
var_dump(str_starts_with($core, "phpinfo()\n\n\n "));
var_dump(str_contains($core, "\n\nConfiguration\n\nPHP Core\n\nDirective => Local Value => Master Value\n"));

// INFO_CONFIGURATION together with INFO_MODULES skips the "PHP Core" section
ob_start();
phpinfo(INFO_CONFIGURATION | INFO_MODULES);
$both = ob_get_clean();
var_dump(str_contains($both, "\n\nConfiguration\n\n"));
var_dump(str_contains($both, "\n\nPHP Core\n\n"));
var_dump(str_contains($both, "\n\nAdditional Modules\n\nModule Name\n"));

// -d moves both columns
ob_start();
phpinfo(INFO_MODULES);
$d = ob_get_clean();
var_dump(str_contains($d, "sqlite3.defensive => On => On\n"));
