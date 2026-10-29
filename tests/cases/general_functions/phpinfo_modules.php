<?php
// The rows each module's PHP_MINFO_FUNCTION prints (ext/<name>/*.c), for the
// ones whose values are ours to report: versions of the linked libraries,
// capability flags, and the class lists SPL and PDO build from their own
// registries. Sections with build-specific values (date, gd, curl, ...) are
// only checked for the row names, since their values depend on the build.
ob_start();
phpinfo(INFO_MODULES);
$m = ob_get_clean();

function row(string $m, string $key): ?string
{
    $needle = "\n$key => ";
    $i = strpos($m, $needle);
    if ($i === false) {
        return null;
    }
    $i += strlen($needle);
    $j = strpos($m, "\n", $i);
    return substr($m, $i, $j - $i);
}

// bt, core and json: a single "enabled" row
var_dump(row($m, 'BCMath support'));
var_dump(row($m, 'Calendar support'));
var_dump(row($m, 'ctype functions'));
var_dump(row($m, 'json support'));
var_dump(row($m, 'GetText Support'));
var_dump(row($m, 'pcntl support'));
var_dump(row($m, 'POSIX support'));
var_dump(row($m, 'Reflection'));
var_dump(row($m, 'Sockets Support'));
var_dump(row($m, 'Tokenizer Support'));
var_dump(row($m, 'xml support'));
var_dump(row($m, 'XML Support'));
var_dump(row($m, 'Zip'));

// library versions
var_dump(row($m, 'SQLite3 support'));
var_dump(row($m, 'SQLite Library'));
var_dump(row($m, 'PDO Driver for SQLite 3.x'));
var_dump(row($m, 'libmagic'));
var_dump(row($m, 'sodium support'));
var_dump(row($m, 'libsodium headers version'));
var_dump(row($m, 'libsodium library version'));
var_dump(row($m, 'iconv implementation'));
var_dump(row($m, 'iconv library version'));
var_dump(row($m, 'timelib version'));
var_dump(row($m, 'Timezone Database'));
var_dump(row($m, 'libmbfl version'));
var_dump(row($m, 'Multibyte regex (oniguruma) version'));
var_dump(row($m, 'Bufzip'));

// hash prints its algorithms space-separated with a trailing space
var_dump(str_starts_with(row($m, 'Hashing Engines'), 'md2 md4 md5 sha1 '));

// PDO builds its driver list from the registry, so the exact set is the
// build's; every name comes from pdo_drivers()
var_dump(row($m, 'PDO support'));
foreach (pdo_drivers() as $drv) {
    if (!in_array($drv, explode(', ', row($m, 'PDO drivers')), true)) {
        echo "driver $drv missing\n";
    }
}

// session lists its handlers with a trailing space
var_dump(row($m, 'Session Support'));
var_dump(row($m, 'Registered save handlers'));
var_dump(row($m, 'Registered serializer handlers'));

// SPL lists interfaces and classes from its registry
var_dump(row($m, 'SPL support'));
var_dump(str_starts_with(row($m, 'Interfaces'), 'OuterIterator, RecursiveIterator, '));
var_dump(str_contains(row($m, 'Classes'), 'ArrayObject'));

// zip's capability rows are Yes/No
var_dump(in_array(row($m, 'BZIP2 compression'), ['Yes', 'No'], true));
var_dump(in_array(row($m, 'AES-256 encryption'), ['Yes', 'No'], true));

// rows whose values are build-specific still exist
foreach (['cURL support', 'GD Support', 'OpenSSL support', 'PCRE Library Version',
          'ZLib Support', 'EXIF Support', 'fileinfo support', 'gmp support',
          'Multibyte Support', 'Readline Support', 'libxml2 Version',
          'PostgreSQL(libpq) Version', 'PDO Driver for MySQL'] as $key) {
    if (row($m, $key) === null) {
        echo "missing row $key\n";
    }
}
