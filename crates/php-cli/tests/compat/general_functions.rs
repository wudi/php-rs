#[test]
fn dl_checks() {
    super::Case::new("general_functions/dl_checks.php", r#"<?php
// dl() before any load: the INI gate and the filename checks report first
var_dump(dl('/path/to/module'));
var_dump(dl(str_repeat('a', 1024)));
"#)
        .check(r#"
Warning: dl(): Temporary module name should contain only filename in Standard input code on line 3
bool(false)

Warning: dl(): Filename exceeds the maximum allowed length of 1024 characters in Standard input code on line 4
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn error_log_directives() {
    super::Case::new(
        "general_functions/error_log_directives.php",
        r#"<?php
$dir = sys_get_temp_dir() . "/phprs_elog_" . getmypid();
$log = "$dir/log.txt";
@mkdir($dir);
ini_set("error_log", $log);
ini_set("log_errors", "1");
echo $undef;
var_dump(error_log("direct", 3, "$dir/plain.txt"));
var_dump(file_get_contents("$dir/plain.txt"));
// the timestamp is the only nondeterministic part
echo preg_replace('/^\[[^\]]*\] /m', '[STAMP] ', file_get_contents($log));
unlink($log);
unlink("$dir/plain.txt");
rmdir($dir);
"#,
    )
    .check(
        r#"
Warning: Undefined variable $undef in Standard input code on line 7
bool(true)
string(6) "direct"
[STAMP] PHP Warning:  Undefined variable $undef in Standard input code on line 7
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zlib")]
#[test]
fn iptc_and_image_sizes() {
    super::Case::new(
        "general_functions/iptc_and_image_sizes.php",
        r#"<?php
// iptcparse / iptcembed round trip, SWF/SWC/TIFF/ICO image size detection and
// the pageinfo functions.
$tag = "\x1c\x02\x69\x00\x06Tauren";
$tags = $tag . "\x1c\x02\x78\x00\x05Hello";
var_dump(iptcparse($tags));
var_dump(iptcparse('no tags here'));

$file = __DIR__ . '/img_size_probe.jpg';
file_put_contents($file, "\xff\xd8\xff\xe0\x00\x02\xff\xda\x00\x02");
$out = iptcembed($tags, $file);
var_dump(strlen($out) > 60, strpos($out, "\xff\xed") !== false, substr($out, -4) !== '');
unlink($file);

$dir = __DIR__ . '/fixtures/image/';
foreach (['200x100.swf', 'test13pix.swf', '200x100.tiff', '32x256.ico'] as $f) {
    $r = getimagesize($dir . $f);
    echo $f, ': ', is_array($r) ? "{$r[0]}x{$r[1]} type {$r[2]} {$r['mime']}" : 'false', "\n";
}

var_dump(phpversion('standard') === PHP_VERSION);
var_dump(is_int(getmypid()));
var_dump(is_int(getmyuid()) || getmyuid() === false);
var_dump(is_int(getmyinode()) || getmyinode() === false);
var_dump(is_int(getlastmod()) || getlastmod() === false);
"#,
    )
    .with_script()
    .fixture(
        "general_functions/fixtures/image/200x100.swf",
        include_bytes!("../../../../tests/cases/general_functions/fixtures/image/200x100.swf"),
    )
    .fixture(
        "general_functions/fixtures/image/200x100.tiff",
        include_bytes!("../../../../tests/cases/general_functions/fixtures/image/200x100.tiff"),
    )
    .fixture(
        "general_functions/fixtures/image/32x256.ico",
        include_bytes!("../../../../tests/cases/general_functions/fixtures/image/32x256.ico"),
    )
    .fixture(
        "general_functions/fixtures/image/test13pix.swf",
        include_bytes!("../../../../tests/cases/general_functions/fixtures/image/test13pix.swf"),
    )
    .check(
        r#"array(2) {
  ["2#105"]=>
  array(1) {
    [0]=>
    string(6) "Tauren"
  }
  ["2#120"]=>
  array(1) {
    [0]=>
    string(5) "Hello"
  }
}
bool(false)
bool(true)
bool(true)
bool(true)
200x100.swf: 200x100 type 4 application/x-shockwave-flash
test13pix.swf: 550x400 type 13 application/x-shockwave-flash
200x100.tiff: 200x100 type 7 image/tiff
32x256.ico: 32x256 type 17 image/vnd.microsoft.icon
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mail_headers() {
    super::Case::new(
        "general_functions/mail_headers.php",
        r#"<?php
// mail() header building, argument checks and the default sendmail outcome.
// The harness redirects sendmail_path to a local failing command;
// the header errors all happen before the sendmail command runs.
foreach ([
    ['To' => 'x'],
    ['Subject' => 'x'],
    [0 => 'x'],
    ['X' => ['k' => 'v']],
    ['X' => [1]],
    ['X' => "a\nb"],
    ['X' => "a\rb"],
    ['X' => "a\0b"],
    ['*:foo1' => 'x'],
    ['foo2:::' => 'x'],
] as $bad) {
    try {
        mail('to@example.com', 'S', 'B', $bad);
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}

try {
    mail("a\0b", 'S', 'B');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    mail('a@b', "S\0", 'B');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    mail('a@b', 'S', 'B', "H\0");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

// a header block that folds is accepted; with no sendmail binary the command
// exits non-zero, so the call reports false
var_dump(@mail('to@example.com', 'S', 'B', "X-Fold: a\r\n b"));
var_dump(ini_get('mail.cr_lf_mode'));
var_dump(ini_set('mail.cr_lf_mode', 'lf'));
"#,
    )
    .ini("sendmail_path=/usr/bin/false")
    .check(
        r#"ValueError: The additional headers cannot contain the "To" header
ValueError: The additional headers cannot contain the "Subject" header
TypeError: Header name cannot be numeric, 0 given
TypeError: Header "X" must only contain numeric keys, "k" found
TypeError: Header "X" must only contain values of type string, int found
ValueError: Header "X" contains LF character that is not allowed in the header
ValueError: Header "X" contains CR character that is not allowed in the header
ValueError: Header "X" contains NULL character that is not allowed in the header
ValueError: Header name "*:foo1" contains invalid characters
ValueError: Header name "foo2:::" contains invalid characters
mail(): Argument #1 ($to) must not contain any null bytes
mail(): Argument #2 ($subject) must not contain any null bytes
mail(): Argument #4 ($additional_headers) must not contain any null bytes
bool(false)
string(4) "crlf"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-zlib", feature = "ext-bz2"))]
#[test]
fn phpinfo_flags() {
    super::Case::new(
        "general_functions/phpinfo_flags.php",
        r#"<?php
// phpinfo() / phpcredits() (ext/standard/info.c, credits.c, main/php_ini.c):
// the INFO_* bitmask, both output modes' shapes, the INI table per module and
// the INFO_VARIABLES dump. The reference build's module list and build strings
// are not reproducible, so this case checks structure rather than bytes: the
// leading line, one section per flag, the "key => value" row shape, and the
// exact rendering of the values that are ours (versions, booleans, "no value").

// INFO_GENERAL reports the compatibility version and registered stream types.
ob_start();
phpinfo(INFO_GENERAL);
$g = ob_get_clean();
var_dump(str_starts_with($g, "phpinfo()\n"));
var_dump(str_contains($g, "\nPHP Version => " . PHP_VERSION . "\n"));
var_dump(str_contains($g, "\nRegistered PHP Streams => "));
var_dump(str_contains($g, "\nRegistered Stream Socket Transports => tcp, udp"));
var_dump(str_contains($g, "\nRegistered Stream Filters => zlib.*, bzip2.*"));

// INFO_LICENSE and INFO_CREDITS are static text.
ob_start();
phpinfo(INFO_LICENSE);
$l = ob_get_clean();
var_dump(str_starts_with($l, "phpinfo()\n") && preg_match('/^(?:PHP|php-rs) License$/m', $l) === 1);

ob_start();
phpinfo(INFO_CREDITS);
$c = ob_get_clean();
var_dump(str_contains($c, "\nPHP Credits\n\nPHP Group\n"));
var_dump(str_contains($c, "Contribution => Authors\n"));
var_dump(str_contains($c, "Module => Authors\n"));

// phpcredits() with no argument is INFO_CREDITS without the "phpinfo()" line.
ob_start();
phpcredits();
$cc = ob_get_clean();
var_dump(str_starts_with($cc, "PHP Credits\n"));
var_dump(str_contains($cc, "\nModule Authors"));
var_dump(str_contains($cc, "\nPHP Quality Assurance Team\n"));
var_dump(str_contains($cc, "\nWebsites and Infrastructure team"));

// phpinfo(0) prints only the leading line; the return value is true.
ob_start();
$r = phpinfo(0);
$z = ob_get_clean();
var_dump($z, $r);
"#,
    )
    .with_script()
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
string(10) "phpinfo()
"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "default")]
#[test]
fn phpinfo_ini() {
    super::Case::new("general_functions/phpinfo_ini.php", r#"<?php
// The per-module INI table of phpinfo(INFO_MODULES): the "Directive => Local
// Value => Master Value" header, the displayer each directive registered
// (`ini_boolean_displayer_cb`, `display_errors_mode`,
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
// colour displayer wraps the value in a span (uv.html_errors is set at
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
"#)
        .with_script()
        .check(r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

// The observed registry is specific to the default module set.
#[cfg(all(
    feature = "default",
    not(any(
        feature = "ext-redis",
        feature = "ext-memcached",
        feature = "ext-mongodb",
        feature = "ext-sqlsrv",
        feature = "ext-pdo-sqlsrv",
        feature = "ext-ev",
        feature = "ext-parallel",
        feature = "ext-pcov",
        feature = "ext-xdebug",
        feature = "ext-yaml",
        feature = "ext-imap"
    ))
))]
#[test]
fn phpinfo_modules() {
    #[cfg(target_os = "linux")]
    let expected = r#"string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
NULL
string(6) "active"
string(7) "enabled"
string(7) "enabled"
string(6) "3.40.1"
string(7) "enabled"
string(4) "5.46"
string(7) "enabled"
string(6) "1.0.18"
string(6) "1.0.18"
string(5) "glibc"
string(4) "2.36"
string(7) "2022.17"
string(8) "internal"
string(5) "1.3.2"
string(5) "6.9.8"
NULL
bool(true)
string(7) "enabled"
string(7) "enabled"
string(11) "files user "
string(29) "php_serialize php php_binary "
string(7) "enabled"
bool(true)
bool(true)
bool(true)
bool(true)
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
string(7) "enabled"
NULL
string(6) "active"
string(7) "enabled"
string(7) "enabled"
string(6) "3.55.0"
string(7) "enabled"
string(4) "5.46"
string(7) "enabled"
string(6) "1.0.22"
string(6) "1.0.22"
string(8) "libiconv"
string(4) "1.11"
string(7) "2022.17"
string(8) "internal"
string(5) "1.3.2"
string(6) "6.9.10"
NULL
bool(true)
string(7) "enabled"
string(7) "enabled"
string(11) "files user "
string(29) "php_serialize php php_binary "
string(7) "enabled"
bool(true)
bool(true)
bool(true)
bool(true)
"#;
    super::Case::new(
        "general_functions/phpinfo_modules.php",
        r#"<?php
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
"#,
    )
    .check(expected.as_bytes(), 0);
}

#[test]
fn phpinfo_streams() {
    super::Case::new("general_functions/phpinfo_streams.php", r#"<?php
ob_start();
$result = phpinfo();
$info = ob_get_clean();

$transports = function_exists('stream_get_transports') ? stream_get_transports() : [];
var_dump(
    $result,
    str_contains($info, "\nRegistered PHP Streams => " . implode(', ', stream_get_wrappers()) . "\n"),
    str_contains($info, "\nRegistered Stream Socket Transports => " . ($transports ? implode(', ', $transports) : 'none registered') . "\n"),
    str_contains($info, "\nRegistered Stream Filters => " . implode(', ', stream_get_filters()) . "\n"),
);
"#)
        .check(b"bool(true)\nbool(true)\nbool(true)\nbool(true)\n", 0);
}

#[test]
fn phpinfo_variables() {
    super::Case::new(
        "general_functions/phpinfo_variables.php",
        r#"<?php
// phpinfo(INFO_VARIABLES) / INFO_ENVIRONMENT / INFO_ALL (main/php_ini.c,
// ext/standard/info.c): a "Variable => Value" table, the superglobals dumped
// one row per element, nested arrays through print_r(), and the
// $GLOBALS-vs-symbol-table split that bug80915 and bug81048 pin.

$_ENV = [];
$_SERVER = [
    'plain' => 'text',
    'num' => 42,
    'float' => 1.5,
    'true' => true,
    'false' => false,
    'null' => null,
    'arr' => ['a' => 1, 'b' => ['c' => 'd']],
];
$_GET = ['q' => 'x&y'];

ob_start();
phpinfo(INFO_VARIABLES);
$v = ob_get_clean();
var_dump(str_starts_with($v, "phpinfo()\n\nPHP Variables\n\nVariable => Value\n"));
var_dump(str_contains($v, "\$_SERVER['plain'] => text\n"));
var_dump(str_contains($v, "\$_SERVER['num'] => 42\n"));
var_dump(str_contains($v, "\$_SERVER['float'] => 1.5\n"));
var_dump(str_contains($v, "\$_SERVER['true'] => 1\n"));
var_dump(str_contains($v, "\$_SERVER['false'] => \n"));
var_dump(str_contains($v, "\$_SERVER['null'] => \n"));
var_dump(str_contains($v, "\$_GET['q'] => x&y\n"));
// nested arrays go through print_r(), including its trailing newline
var_dump(str_contains($v, "\$_SERVER['arr'] => Array\n(\n    [a] => 1\n"));
// an assigned $_ENV is not replaced by the environment
var_dump(!str_contains($v, "\$_ENV["));

// a reference to $_SERVER still dumps (bug80915)
$_SERVER = ['test' => 'test'];
$reference =& $_SERVER;
ob_start();
phpinfo(INFO_VARIABLES);
$v2 = ob_get_clean();
var_dump(str_contains($v2, "\$_SERVER['test'] => test\n"));

// Environment lists the process environment, one row per entry
ob_start();
phpinfo(INFO_ENVIRONMENT);
$e = ob_get_clean();
var_dump(str_starts_with($e, "phpinfo()\n\nEnvironment\n\nVariable => Value\n"));
var_dump(str_contains($e, "\nPATH => "));

// INFO_ALL is the whole thing: every section header in order
ob_start();
phpinfo();
$a = ob_get_clean();
var_dump(str_contains($a, "\n\nPHP Credits\n"));
var_dump(preg_match('/^(?:PHP|php-rs) License$/m', $a) === 1);
var_dump(str_contains($a, "\n\nEnvironment\n\nVariable => Value\n"));
var_dump(substr_count($a, "\n\nPHP Variables\n\nVariable => Value\n"));
"#,
    )
    .with_script()
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn proc_open_close_pipes() {
    super::Case::new("general_functions/proc_open_close_pipes.php", r#"<?php
// proc_close closes the child's pipe ends before waiting, so /bin/cat sees
// EOF and proc_open.c:288's "Close all handles to avoid a deadlock" holds;
// the $pipes streams become Unknown resources (proc_open.c:291).
$ds = array(0 => array("pipe","r"), 1 => array("pipe","w"));
$cat = proc_open("/bin/cat", $ds, $pipes);
var_dump(fwrite($pipes[0], "hi\n"));
var_dump(fread($pipes[1], 3));
var_dump(proc_close($cat));
var_dump($pipes[0], $pipes[1]);
try {
    fwrite($pipes[0], "x");
} catch (TypeError $e) {
    echo "TypeError\n";
}
"#)
        .check(b"int(3)\nstring(3) \"hi\n\"\nint(0)\nresource(4) of type (Unknown)\nresource(5) of type (Unknown)\nTypeError\n", 0);
}

#[test]
fn putenv_invalid() {
    super::Case::new(
        "general_functions/putenv_invalid.php",
        r#"<?php
foreach (['=123', ''] as $s) {
    try { putenv($s); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
putenv('CFGVAR_TEST=1');
var_dump(getenv('CFGVAR_TEST'));
"#,
    )
    .check(
        r#"putenv(): Argument #1 ($assignment) must have a valid syntax
putenv(): Argument #1 ($assignment) must have a valid syntax
string(1) "1"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn settype_and_gettype() {
    super::Case::new(
        "general_functions/settype_and_gettype.php",
        r#"<?php
// settype() through a typed property reference and gettype() of a closed
// resource
class Test {
    public int $x;
}
$test = new Test;
$test->x = 42;
settype($test->x, 'string');
var_dump($test->x);
try {
    settype($test->x, 'array');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($test->x);

$fp = fopen(__FILE__, 'r');
fclose($fp);
var_dump(gettype($fp));

$o = new stdClass;
try {
    settype($o, 'string');
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($o);

// C isspace in intval()'s base-0 prefix scan
var_dump(intval(" \t\n\r\f\v0b111", 0));
var_dump(intval(" \t\n\r\f\v-0b111", 0));
"#,
    )
    .with_script()
    .check(
        r#"int(42)
Cannot assign array to reference held by property Test::$x of type int
int(42)
string(17) "resource (closed)"
Object of class stdClass could not be converted to string
string(0) ""
int(7)
int(-7)
"#
        .as_bytes(),
        0,
    );
}
