#[test]
fn autoload_exception_propagates() {
    super::Case::new("reflection/autoload_exception_propagates.php", r#"<?php
// `lookup_class` keeps the exception an autoloader threw, so the
// Reflection* constructors must not replace it with "Class ... does not exist"
// (reflection_class_object_ctor's RETURN_THROWS, php_reflection.c:4201).
$dir = sys_get_temp_dir() . '/php-rs-autoload-' . getmypid();
@mkdir($dir);
file_put_contents("$dir/bad.php", "<?php\nclass A { if }\n");
spl_autoload_register(function ($c) use ($dir) {
    require "$dir/bad.php";
});
foreach (['ReflectionClass', 'ReflectionMethod'] as $rc) {
    try {
        $rc === 'ReflectionClass' ? new ReflectionClass('A') : new ReflectionMethod('A', 'b');
    } catch (Throwable $e) {
        // the ", expecting ..." clause is not reproduced: only the class matters here
        echo $rc, ': ', get_class($e), ': ',
            str_starts_with($e->getMessage(), 'syntax error') ? "syntax error\n" : $e->getMessage() . "\n";
    }
}
unlink("$dir/bad.php");
rmdir($dir);
"#)
        .check(b"ReflectionClass: ParseError: syntax error\nReflectionMethod: ParseError: syntax error\n", 0);
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn composer_extensions() {
    super::Case::new("reflection/composer_extensions.php", r#"<?php
// requires: ctype iconv mbstring
require __DIR__ . '/module_label.inc';
foreach (['ctype', 'ICONV', 'MbString', 'Session'] as $extension) {
    var_dump(extension_loaded($extension));
}
foreach (['mysqlnd', 'pdo_mysql', 'lexbor', opcache_get_configuration()['version']['opcache_product_name']] as $extension) {
    $reflection = new ReflectionExtension($extension);
    var_dump(moduleLabel($reflection->getName()), $reflection->getVersion(), $reflection->getDependencies());
}
var_dump(phpversion('mysqlnd'));
(new ReflectionExtension('mysqlnd'))->info();
"#)
        .with_script()
        .fixture("reflection/module_label.inc", super::REFLECTION_MODULE_LABEL_INC.as_bytes())
        .check(r#"bool(true)
bool(true)
bool(true)
bool(true)
string(7) "mysqlnd"
string(18) "mysqlnd 8.5.14-dev"
array(1) {
  ["standard"]=>
  string(8) "Required"
}
string(9) "pdo_mysql"
string(10) "8.5.14-dev"
array(2) {
  ["pdo"]=>
  string(8) "Required"
  ["mysqlnd"]=>
  string(8) "Required"
}
string(6) "lexbor"
string(10) "8.5.14-dev"
array(0) {
}
string(7) "Opcache"
string(10) "8.5.14-dev"
array(0) {
}
string(18) "mysqlnd 8.5.14-dev"

mysqlnd

mysqlnd => enabled
Version => mysqlnd 8.5.14-dev
Compression => supported
core SSL => supported
extended SSL => supported
Command buffer size => 4096
Read buffer size => 32768
Read timeout => 86400
Collecting statistics => Yes
Collecting memory statistics => No
Tracing => n/a
Loaded plugins => mysqlnd,debug_trace,auth_plugin_mysql_native_password,auth_plugin_mysql_clear_password,auth_plugin_caching_sha2_password,auth_plugin_sha256_password
API Extensions => mysqli,pdo_mysql
"#.as_bytes(), 0);
}

#[test]
fn constant_metadata() {
    super::Case::new("reflection/constant_metadata.php", r#"<?php
// ReflectionConstant reports the registered constant's metadata: canonical
// name, defining file, extension module and attributes.
namespace Foo {
    const C = 42;
}
namespace {
    #[Deprecated(message: 'gone', since: '1.2')]
    const CT = 42;
    define('RT', 6);
    $r = new ReflectionConstant('CT');
    var_dump($r->getName(), $r->getFileName() !== false, $r->isDeprecated(), $r->getAttributes());
    var_dump($r->getExtensionName(), $r->getExtension());
    var_dump((new ReflectionConstant('RT'))->getExtension());
    var_dump((new ReflectionConstant('RT'))->getExtensionName());
    var_dump((new ReflectionConstant('RT'))->getFileName() !== false);
    var_dump((new ReflectionConstant('PHP_VERSION'))->getExtensionName());
    var_dump((new ReflectionConstant('JSON_ERROR_NONE'))->getExtensionName());
    var_dump((new ReflectionConstant('E_STRICT'))->getExtensionName(), (new ReflectionConstant('E_STRICT'))->isDeprecated());
    var_dump((new ReflectionConstant('E_STRICT'))->getAttributes());
    foreach (['C', '\C', 'Foo\C', '\Foo\C', 'foo\C'] as $n) {
        $r = new \ReflectionConstant($n);
        var_dump($r->getName(), $r->getNamespaceName(), $r->getShortName());
    }
}
"#)
        .check(r#"string(2) "CT"
bool(true)
bool(true)
array(1) {
  [0]=>
  object(ReflectionAttribute)#@ID2@ (1) {
    ["name"]=>
    string(10) "Deprecated"
  }
}
bool(false)
NULL
NULL
bool(false)
bool(true)
string(4) "Core"
string(4) "json"
string(4) "Core"
bool(true)
array(1) {
  [0]=>
  object(ReflectionAttribute)#@ID3@ (1) {
    ["name"]=>
    string(10) "Deprecated"
  }
}

Fatal error: Uncaught ReflectionException: Constant "C" does not exist in Standard input code:22
Stack trace:
#0 Standard input code(22): ReflectionConstant->__construct('C')
#1 {main}
  thrown in Standard input code on line 22
"#.as_bytes(), 255);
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
fn declared_registry() {
    super::Case::new(
        "reflection/declared_registry.php",
        r#"<?php
// the reflected extension/class/interface/constant registry, as MINIT filled it
require __DIR__ . '/module_label.inc';
echo implode(",", array_map("moduleLabel", get_loaded_extensions(true))), "\n";
var_dump(count(get_loaded_extensions()));
define("USER_CONST", "test");
var_dump(count(get_defined_constants()));
var_dump(count(get_defined_constants(true)));

class UserClass {
}

interface UserIface {
}

trait UserTrait {
}

$classes = get_declared_classes();
var_dump(end($classes));
var_dump(array_slice(get_declared_interfaces(), -1));
var_dump(get_declared_traits());

var_dump(count(get_extension_funcs("standard")));
var_dump(count(get_extension_funcs("zend")));
var_dump(get_extension_funcs("Reflection"));
var_dump(get_extension_funcs("nonesuch"));
"#,
    )
    .with_script()
    .fixture(
        "reflection/module_label.inc",
        super::REFLECTION_MODULE_LABEL_INC.as_bytes(),
    )
    .check(
        [
            r#"Opcache
int(66)
"#,
            if cfg!(target_os = "linux") {
                r#"int(3167)
int(43)
"#
            } else {
                r#"int(3026)
int(42)
"#
            },
            r#"string(9) "UserClass"
array(1) {
  [0]=>
  string(9) "UserIface"
}
array(1) {
  [0]=>
  string(9) "UserTrait"
}
int(545)
int(62)
bool(false)
bool(false)
"#,
        ]
        .concat()
        .as_bytes(),
        0,
    );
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
fn extension_dependencies() {
    super::Case::new(
        "reflection/extension_dependencies.php",
        r#"<?php
// Dependency spelling and ordering belong to the module entry, even for a
require __DIR__ . '/module_label.inc';
// module whose Rust implementation is split across several files.
foreach (get_loaded_extensions() as $name) {
    echo moduleLabel($name), "\n";
    var_dump((new ReflectionExtension($name))->getDependencies());
}

// Registration numbers differ from the order get_loaded_extensions reports.
foreach (['openssl', 'libxml', 'lexbor', 'dom', 'uri', 'json', 'SPL', 'session', 'exif'] as $name) {
    preg_match('/extension #(\d+) /', (string) new ReflectionExtension($name), $match);
    echo $name, ':', $match[1], "\n";
}
"#,
    )
    .with_script()
    .fixture(
        "reflection/module_label.inc",
        super::REFLECTION_MODULE_LABEL_INC.as_bytes(),
    )
    .check(
        [
            r#"Core
array(0) {
}
date
array(0) {
}
lexbor
array(0) {
}
openssl
array(0) {
}
pcre
array(0) {
}
sqlite3
array(0) {
}
zlib
array(0) {
}
bcmath
array(0) {
}
bz2
array(0) {
}
calendar
array(0) {
}
ctype
array(0) {
}
curl
array(0) {
}
dba
array(0) {
}
uri
array(1) {
  ["lexbor"]=>
  string(8) "Required"
}
json
array(0) {
}
mbstring
array(1) {
  ["pcre"]=>
  string(8) "Required"
}
SPL
array(1) {
  ["json"]=>
  string(8) "Required"
}
FFI
array(0) {
}
fileinfo
array(0) {
}
filter
array(0) {
}
ftp
array(0) {
}
gd
array(0) {
}
gettext
array(0) {
}
gmp
array(0) {
}
hash
array(0) {
}
iconv
array(0) {
}
intl
array(0) {
}
session
array(1) {
  ["spl"]=>
  string(8) "Optional"
}
ldap
array(0) {
}
standard
array(2) {
  ["uri"]=>
  string(8) "Required"
  ["session"]=>
  string(8) "Optional"
}
libxml
array(1) {
  ["standard"]=>
  string(8) "Required"
}
mysqlnd
array(1) {
  ["standard"]=>
  string(8) "Required"
}
mysqli
array(2) {
  ["spl"]=>
  string(8) "Required"
  ["mysqlnd"]=>
  string(8) "Required"
}
odbc
array(0) {
}
Opcache
array(0) {
}
pcntl
array(0) {
}
PDO
array(1) {
  ["spl"]=>
  string(8) "Required"
}
pdo_dblib
array(1) {
  ["pdo"]=>
  string(8) "Required"
}
pdo_mysql
array(2) {
  ["pdo"]=>
  string(8) "Required"
  ["mysqlnd"]=>
  string(8) "Required"
}
PDO_ODBC
array(1) {
  ["pdo"]=>
  string(8) "Required"
}
pdo_pgsql
array(1) {
  ["pdo"]=>
  string(8) "Required"
}
pdo_sqlite
array(1) {
  ["pdo"]=>
  string(8) "Required"
}
pgsql
array(1) {
  ["pcre"]=>
  string(8) "Required"
}
Phar
array(7) {
  ["apc"]=>
  string(8) "Optional"
  ["bz2"]=>
  string(8) "Optional"
  ["openssl"]=>
  string(8) "Optional"
  ["zlib"]=>
  string(8) "Optional"
  ["standard"]=>
  string(8) "Optional"
  ["hash"]=>
  string(8) "Required"
  ["spl"]=>
  string(8) "Required"
}
posix
array(0) {
}
random
array(0) {
}
readline
array(0) {
}
Reflection
array(0) {
}
exif
array(2) {
  ["standard"]=>
  string(8) "Required"
  ["mbstring"]=>
  string(8) "Optional"
}
shmop
array(0) {
}
SimpleXML
array(2) {
  ["libxml"]=>
  string(8) "Required"
  ["spl"]=>
  string(8) "Required"
}
snmp
array(1) {
  ["spl"]=>
  string(8) "Required"
}
soap
array(3) {
  ["date"]=>
  string(8) "Required"
  ["libxml"]=>
  string(8) "Required"
  ["session"]=>
  string(8) "Optional"
}
sockets
array(0) {
}
sodium
array(1) {
  ["standard"]=>
  string(8) "Required"
}
sysvmsg
array(0) {
}
sysvsem
array(0) {
}
sysvshm
array(0) {
}
tidy
array(0) {
}
tokenizer
array(0) {
}
dom
array(3) {
  ["libxml"]=>
  string(8) "Required"
  ["lexbor"]=>
  string(8) "Required"
  ["domxml"]=>
  string(9) "Conflicts"
}
xml
array(1) {
  ["libxml"]=>
  string(8) "Required"
}
xmlreader
array(2) {
  ["dom"]=>
  string(8) "Required"
  ["libxml"]=>
  string(8) "Required"
}
xmlwriter
array(1) {
  ["libxml"]=>
  string(8) "Required"
}
xsl
array(2) {
  ["libxml"]=>
  string(8) "Required"
  ["dom"]=>
  string(8) "Required"
}
zip
array(1) {
  ["pcre"]=>
  string(8) "Required"
}
openssl:3
libxml:2
lexbor:13
dom:14
uri:60
json:27
"#,
            if cfg!(target_os = "linux") {
                r#"SPL:31
"#
            } else {
                r#"SPL:30
"#
            },
            r#"session:48
exif:16
"#,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-intl", feature = "ext-pgsql"))]
#[test]
fn extension_function_metadata() {
    super::Case::new("reflection/extension_function_metadata.php", r#"<?php
// INI ownership and canonical registration order use the same module registry.
var_dump(ini_get_all('iconv', false));
foreach (['dom', 'intl', 'ftp', 'pgsql', 'Core'] as $name) {
    $functions = get_extension_funcs($name);
    echo $name, ':', json_encode($functions), "\n";
    echo 'reflection:', json_encode(array_keys((new ReflectionExtension($name))->getFunctions())), "\n";
}
"#)
        .check(r#"array(3) {
  ["iconv.input_encoding"]=>
  string(0) ""
  ["iconv.internal_encoding"]=>
  string(0) ""
  ["iconv.output_encoding"]=>
  string(0) ""
}
dom:["dom_import_simplexml","Dom\\import_simplexml"]
reflection:["dom_import_simplexml","Dom\\import_simplexml"]
intl:["intlcal_create_instance","intlcal_get_keyword_values_for_locale","intlcal_get_now","intlcal_get_available_locales","intlcal_get","intlcal_get_time","intlcal_set_time","intlcal_add","intlcal_set_time_zone","intlcal_after","intlcal_before","intlcal_set","intlcal_roll","intlcal_clear","intlcal_field_difference","intlcal_get_actual_maximum","intlcal_get_actual_minimum","intlcal_get_day_of_week_type","intlcal_get_first_day_of_week","intlcal_get_least_maximum","intlcal_get_greatest_minimum","intlcal_get_locale","intlcal_get_maximum","intlcal_get_minimal_days_in_first_week","intlcal_set_minimal_days_in_first_week","intlcal_get_minimum","intlcal_get_time_zone","intlcal_get_type","intlcal_get_weekend_transition","intlcal_in_daylight_time","intlcal_is_lenient","intlcal_is_set","intlcal_is_equivalent_to","intlcal_is_weekend","intlcal_set_first_day_of_week","intlcal_set_lenient","intlcal_get_repeated_wall_time_option","intlcal_equals","intlcal_get_skipped_wall_time_option","intlcal_set_repeated_wall_time_option","intlcal_set_skipped_wall_time_option","intlcal_from_date_time","intlcal_to_date_time","intlcal_get_error_code","intlcal_get_error_message","intlgregcal_create_instance","intlgregcal_set_gregorian_change","intlgregcal_get_gregorian_change","intlgregcal_is_leap_year","collator_create","collator_compare","collator_get_attribute","collator_set_attribute","collator_get_strength","collator_set_strength","collator_sort","collator_sort_with_sort_keys","collator_asort","collator_get_locale","collator_get_error_code","collator_get_error_message","collator_get_sort_key","intl_get_error_code","intl_get_error_message","intl_is_failure","intl_error_name","datefmt_create","datefmt_get_datetype","datefmt_get_timetype","datefmt_get_calendar","datefmt_set_calendar","datefmt_get_timezone_id","datefmt_get_calendar_object","datefmt_get_timezone","datefmt_set_timezone","datefmt_set_pattern","datefmt_get_pattern","datefmt_get_locale","datefmt_set_lenient","datefmt_is_lenient","datefmt_format","datefmt_format_object","datefmt_parse","datefmt_localtime","datefmt_get_error_code","datefmt_get_error_message","numfmt_create","numfmt_format","numfmt_parse","numfmt_format_currency","numfmt_parse_currency","numfmt_set_attribute","numfmt_get_attribute","numfmt_set_text_attribute","numfmt_get_text_attribute","numfmt_set_symbol","numfmt_get_symbol","numfmt_set_pattern","numfmt_get_pattern","numfmt_get_locale","numfmt_get_error_code","numfmt_get_error_message","grapheme_strlen","grapheme_strpos","grapheme_stripos","grapheme_strrpos","grapheme_strripos","grapheme_substr","grapheme_strstr","grapheme_stristr","grapheme_str_split","grapheme_levenshtein","grapheme_extract","idn_to_ascii","idn_to_utf8","locale_get_default","locale_set_default","locale_get_primary_language","locale_get_script","locale_get_region","locale_get_keywords","locale_get_display_script","locale_get_display_region","locale_get_display_name","locale_get_display_language","locale_get_display_variant","locale_compose","locale_parse","locale_get_all_variants","locale_filter_matches","locale_canonicalize","locale_lookup","locale_accept_from_http","locale_is_right_to_left","locale_add_likely_subtags","locale_minimize_subtags","msgfmt_create","msgfmt_format","msgfmt_format_message","msgfmt_parse","msgfmt_parse_message","msgfmt_set_pattern","msgfmt_get_pattern","msgfmt_get_locale","msgfmt_get_error_code","msgfmt_get_error_message","normalizer_normalize","normalizer_is_normalized","normalizer_get_raw_decomposition","resourcebundle_create","resourcebundle_get","resourcebundle_count","resourcebundle_locales","resourcebundle_get_error_code","resourcebundle_get_error_message","intltz_count_equivalent_ids","intltz_create_default","intltz_create_enumeration","intltz_create_time_zone","intltz_create_time_zone_id_enumeration","intltz_from_date_time_zone","intltz_get_canonical_id","intltz_get_display_name","intltz_get_dst_savings","intltz_get_equivalent_id","intltz_get_error_code","intltz_get_error_message","intltz_get_gmt","intltz_get_id","intltz_get_offset","intltz_get_raw_offset","intltz_get_region","intltz_get_tz_data_version","intltz_get_unknown","intltz_get_windows_id","intltz_get_id_for_windows_id","intltz_has_same_rules","intltz_to_date_time_zone","intltz_use_daylight_time","intltz_get_iana_id","transliterator_create","transliterator_create_from_rules","transliterator_list_ids","transliterator_create_inverse","transliterator_transliterate","transliterator_get_error_code","transliterator_get_error_message"]
reflection:["intlcal_create_instance","intlcal_get_keyword_values_for_locale","intlcal_get_now","intlcal_get_available_locales","intlcal_get","intlcal_get_time","intlcal_set_time","intlcal_add","intlcal_set_time_zone","intlcal_after","intlcal_before","intlcal_set","intlcal_roll","intlcal_clear","intlcal_field_difference","intlcal_get_actual_maximum","intlcal_get_actual_minimum","intlcal_get_day_of_week_type","intlcal_get_first_day_of_week","intlcal_get_least_maximum","intlcal_get_greatest_minimum","intlcal_get_locale","intlcal_get_maximum","intlcal_get_minimal_days_in_first_week","intlcal_set_minimal_days_in_first_week","intlcal_get_minimum","intlcal_get_time_zone","intlcal_get_type","intlcal_get_weekend_transition","intlcal_in_daylight_time","intlcal_is_lenient","intlcal_is_set","intlcal_is_equivalent_to","intlcal_is_weekend","intlcal_set_first_day_of_week","intlcal_set_lenient","intlcal_get_repeated_wall_time_option","intlcal_equals","intlcal_get_skipped_wall_time_option","intlcal_set_repeated_wall_time_option","intlcal_set_skipped_wall_time_option","intlcal_from_date_time","intlcal_to_date_time","intlcal_get_error_code","intlcal_get_error_message","intlgregcal_create_instance","intlgregcal_set_gregorian_change","intlgregcal_get_gregorian_change","intlgregcal_is_leap_year","collator_create","collator_compare","collator_get_attribute","collator_set_attribute","collator_get_strength","collator_set_strength","collator_sort","collator_sort_with_sort_keys","collator_asort","collator_get_locale","collator_get_error_code","collator_get_error_message","collator_get_sort_key","intl_get_error_code","intl_get_error_message","intl_is_failure","intl_error_name","datefmt_create","datefmt_get_datetype","datefmt_get_timetype","datefmt_get_calendar","datefmt_set_calendar","datefmt_get_timezone_id","datefmt_get_calendar_object","datefmt_get_timezone","datefmt_set_timezone","datefmt_set_pattern","datefmt_get_pattern","datefmt_get_locale","datefmt_set_lenient","datefmt_is_lenient","datefmt_format","datefmt_format_object","datefmt_parse","datefmt_localtime","datefmt_get_error_code","datefmt_get_error_message","numfmt_create","numfmt_format","numfmt_parse","numfmt_format_currency","numfmt_parse_currency","numfmt_set_attribute","numfmt_get_attribute","numfmt_set_text_attribute","numfmt_get_text_attribute","numfmt_set_symbol","numfmt_get_symbol","numfmt_set_pattern","numfmt_get_pattern","numfmt_get_locale","numfmt_get_error_code","numfmt_get_error_message","grapheme_strlen","grapheme_strpos","grapheme_stripos","grapheme_strrpos","grapheme_strripos","grapheme_substr","grapheme_strstr","grapheme_stristr","grapheme_str_split","grapheme_levenshtein","grapheme_extract","idn_to_ascii","idn_to_utf8","locale_get_default","locale_set_default","locale_get_primary_language","locale_get_script","locale_get_region","locale_get_keywords","locale_get_display_script","locale_get_display_region","locale_get_display_name","locale_get_display_language","locale_get_display_variant","locale_compose","locale_parse","locale_get_all_variants","locale_filter_matches","locale_canonicalize","locale_lookup","locale_accept_from_http","locale_is_right_to_left","locale_add_likely_subtags","locale_minimize_subtags","msgfmt_create","msgfmt_format","msgfmt_format_message","msgfmt_parse","msgfmt_parse_message","msgfmt_set_pattern","msgfmt_get_pattern","msgfmt_get_locale","msgfmt_get_error_code","msgfmt_get_error_message","normalizer_normalize","normalizer_is_normalized","normalizer_get_raw_decomposition","resourcebundle_create","resourcebundle_get","resourcebundle_count","resourcebundle_locales","resourcebundle_get_error_code","resourcebundle_get_error_message","intltz_count_equivalent_ids","intltz_create_default","intltz_create_enumeration","intltz_create_time_zone","intltz_create_time_zone_id_enumeration","intltz_from_date_time_zone","intltz_get_canonical_id","intltz_get_display_name","intltz_get_dst_savings","intltz_get_equivalent_id","intltz_get_error_code","intltz_get_error_message","intltz_get_gmt","intltz_get_id","intltz_get_offset","intltz_get_raw_offset","intltz_get_region","intltz_get_tz_data_version","intltz_get_unknown","intltz_get_windows_id","intltz_get_id_for_windows_id","intltz_has_same_rules","intltz_to_date_time_zone","intltz_use_daylight_time","intltz_get_iana_id","transliterator_create","transliterator_create_from_rules","transliterator_list_ids","transliterator_create_inverse","transliterator_transliterate","transliterator_get_error_code","transliterator_get_error_message"]
ftp:["ftp_connect","ftp_ssl_connect","ftp_login","ftp_pwd","ftp_cdup","ftp_chdir","ftp_exec","ftp_raw","ftp_mkdir","ftp_rmdir","ftp_chmod","ftp_alloc","ftp_nlist","ftp_rawlist","ftp_mlsd","ftp_systype","ftp_fget","ftp_nb_fget","ftp_pasv","ftp_get","ftp_nb_get","ftp_nb_continue","ftp_fput","ftp_nb_fput","ftp_put","ftp_append","ftp_nb_put","ftp_size","ftp_mdtm","ftp_rename","ftp_delete","ftp_site","ftp_close","ftp_quit","ftp_set_option","ftp_get_option"]
reflection:["ftp_connect","ftp_ssl_connect","ftp_login","ftp_pwd","ftp_cdup","ftp_chdir","ftp_exec","ftp_raw","ftp_mkdir","ftp_rmdir","ftp_chmod","ftp_alloc","ftp_nlist","ftp_rawlist","ftp_mlsd","ftp_systype","ftp_fget","ftp_nb_fget","ftp_pasv","ftp_get","ftp_nb_get","ftp_nb_continue","ftp_fput","ftp_nb_fput","ftp_put","ftp_append","ftp_nb_put","ftp_size","ftp_mdtm","ftp_rename","ftp_delete","ftp_site","ftp_close","ftp_quit","ftp_set_option","ftp_get_option"]
pgsql:["pg_connect","pg_pconnect","pg_connect_poll","pg_close","pg_dbname","pg_last_error","pg_errormessage","pg_options","pg_port","pg_tty","pg_host","pg_version","pg_jit","pg_parameter_status","pg_ping","pg_query","pg_exec","pg_query_params","pg_prepare","pg_execute","pg_num_rows","pg_numrows","pg_num_fields","pg_numfields","pg_affected_rows","pg_cmdtuples","pg_last_notice","pg_field_table","pg_field_name","pg_fieldname","pg_field_size","pg_fieldsize","pg_field_type","pg_fieldtype","pg_field_type_oid","pg_field_num","pg_fieldnum","pg_fetch_result","pg_result","pg_fetch_row","pg_fetch_assoc","pg_fetch_array","pg_fetch_object","pg_fetch_all","pg_fetch_all_columns","pg_result_seek","pg_field_prtlen","pg_fieldprtlen","pg_field_is_null","pg_fieldisnull","pg_free_result","pg_freeresult","pg_last_oid","pg_getlastoid","pg_trace","pg_untrace","pg_lo_create","pg_locreate","pg_lo_unlink","pg_lounlink","pg_lo_open","pg_loopen","pg_lo_close","pg_loclose","pg_lo_read","pg_loread","pg_lo_write","pg_lowrite","pg_lo_read_all","pg_loreadall","pg_lo_import","pg_loimport","pg_lo_export","pg_loexport","pg_lo_seek","pg_lo_tell","pg_lo_truncate","pg_set_error_verbosity","pg_set_client_encoding","pg_setclientencoding","pg_client_encoding","pg_clientencoding","pg_end_copy","pg_put_line","pg_copy_to","pg_copy_from","pg_escape_string","pg_escape_bytea","pg_unescape_bytea","pg_escape_literal","pg_escape_identifier","pg_result_error","pg_result_error_field","pg_connection_status","pg_transaction_status","pg_connection_reset","pg_cancel_query","pg_connection_busy","pg_send_query","pg_send_query_params","pg_send_prepare","pg_send_execute","pg_get_result","pg_result_status","pg_get_notify","pg_get_pid","pg_socket","pg_consume_input","pg_flush","pg_meta_data","pg_convert","pg_insert","pg_update","pg_delete","pg_select","pg_set_error_context_visibility","pg_result_memory_size","pg_change_password","pg_put_copy_data","pg_put_copy_end","pg_socket_poll","pg_set_chunked_rows_size","pg_close_stmt"]
reflection:["pg_connect","pg_pconnect","pg_connect_poll","pg_close","pg_dbname","pg_last_error","pg_errormessage","pg_options","pg_port","pg_tty","pg_host","pg_version","pg_jit","pg_parameter_status","pg_ping","pg_query","pg_exec","pg_query_params","pg_prepare","pg_execute","pg_num_rows","pg_numrows","pg_num_fields","pg_numfields","pg_affected_rows","pg_cmdtuples","pg_last_notice","pg_field_table","pg_field_name","pg_fieldname","pg_field_size","pg_fieldsize","pg_field_type","pg_fieldtype","pg_field_type_oid","pg_field_num","pg_fieldnum","pg_fetch_result","pg_result","pg_fetch_row","pg_fetch_assoc","pg_fetch_array","pg_fetch_object","pg_fetch_all","pg_fetch_all_columns","pg_result_seek","pg_field_prtlen","pg_fieldprtlen","pg_field_is_null","pg_fieldisnull","pg_free_result","pg_freeresult","pg_last_oid","pg_getlastoid","pg_trace","pg_untrace","pg_lo_create","pg_locreate","pg_lo_unlink","pg_lounlink","pg_lo_open","pg_loopen","pg_lo_close","pg_loclose","pg_lo_read","pg_loread","pg_lo_write","pg_lowrite","pg_lo_read_all","pg_loreadall","pg_lo_import","pg_loimport","pg_lo_export","pg_loexport","pg_lo_seek","pg_lo_tell","pg_lo_truncate","pg_set_error_verbosity","pg_set_client_encoding","pg_setclientencoding","pg_client_encoding","pg_clientencoding","pg_end_copy","pg_put_line","pg_copy_to","pg_copy_from","pg_escape_string","pg_escape_bytea","pg_unescape_bytea","pg_escape_literal","pg_escape_identifier","pg_result_error","pg_result_error_field","pg_connection_status","pg_transaction_status","pg_connection_reset","pg_cancel_query","pg_connection_busy","pg_send_query","pg_send_query_params","pg_send_prepare","pg_send_execute","pg_get_result","pg_result_status","pg_get_notify","pg_get_pid","pg_socket","pg_consume_input","pg_flush","pg_meta_data","pg_convert","pg_insert","pg_update","pg_delete","pg_select","pg_set_error_context_visibility","pg_result_memory_size","pg_change_password","pg_put_copy_data","pg_put_copy_end","pg_socket_poll","pg_set_chunked_rows_size","pg_close_stmt"]
Core:["clone","exit","die","zend_version","func_num_args","func_get_arg","func_get_args","strlen","strcmp","strncmp","strcasecmp","strncasecmp","error_reporting","define","defined","get_class","get_called_class","get_parent_class","is_subclass_of","is_a","get_class_vars","get_object_vars","get_mangled_object_vars","get_class_methods","method_exists","property_exists","class_exists","interface_exists","trait_exists","enum_exists","function_exists","class_alias","get_included_files","get_required_files","trigger_error","user_error","set_error_handler","restore_error_handler","get_error_handler","set_exception_handler","restore_exception_handler","get_exception_handler","get_declared_classes","get_declared_traits","get_declared_interfaces","get_defined_functions","get_defined_vars","get_resource_type","get_resource_id","get_resources","get_loaded_extensions","get_defined_constants","debug_backtrace","debug_print_backtrace","extension_loaded","get_extension_funcs","gc_mem_caches","gc_collect_cycles","gc_enabled","gc_enable","gc_disable","gc_status"]
reflection:["clone","exit","die","zend_version","func_num_args","func_get_arg","func_get_args","strlen","strcmp","strncmp","strcasecmp","strncasecmp","error_reporting","define","defined","get_class","get_called_class","get_parent_class","is_subclass_of","is_a","get_class_vars","get_object_vars","get_mangled_object_vars","get_class_methods","method_exists","property_exists","class_exists","interface_exists","trait_exists","enum_exists","function_exists","class_alias","get_included_files","get_required_files","trigger_error","user_error","set_error_handler","restore_error_handler","get_error_handler","set_exception_handler","restore_exception_handler","get_exception_handler","get_declared_classes","get_declared_traits","get_declared_interfaces","get_defined_functions","get_defined_vars","get_resource_type","get_resource_id","get_resources","get_loaded_extensions","get_defined_constants","debug_backtrace","debug_print_backtrace","extension_loaded","get_extension_funcs","gc_mem_caches","gc_collect_cycles","gc_enabled","gc_enable","gc_disable","gc_status"]
"#.as_bytes(), 0);
}

#[test]
fn extension_modules_cli() {
    super::Case::new(
        "reflection/extension_modules_cli.php",
        r#"<?php
// The product name affects alphabetical order. Check the raw CLI list
// against each runtime's registered names, including both section headings.
$modules = get_loaded_extensions();
$engine = get_loaded_extensions(true);
sort($modules, SORT_STRING | SORT_FLAG_CASE);
sort($engine, SORT_STRING | SORT_FLAG_CASE);
$expected = ['[PHP Modules]', ...$modules, '', '[Zend Modules]', ...$engine, ''];
exec(escapeshellarg(PHP_BINARY) . ' -n -m', $lines, $status);
var_dump($status, $lines === $expected);
if ($lines !== $expected) {
    var_dump($lines);
}
"#,
    )
    .with_script()
    .check(b"int(0)\nbool(true)\n", 0);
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
fn extension_registry() {
    super::Case::new("reflection/extension_registry.php", r#"<?php
// Every reported PHP module has one identity and version across introspection.
require __DIR__ . '/module_label.inc';
echo implode(',', array_map('moduleLabel', get_loaded_extensions())), "\n";
echo implode(',', array_map('moduleLabel', get_loaded_extensions(true))), "\n";
foreach (get_loaded_extensions() as $name) {
    $upper = strtoupper($name);
    $extension = new ReflectionExtension($upper);
    var_dump(
        moduleLabel($name),
        extension_loaded($name),
        extension_loaded($upper),
        moduleLabel($extension->getName()),
        $extension->getName() === $name,
        phpversion($upper),
        $extension->getVersion()
    );
}

// Only get_extension_funcs accepts the legacy alias for Core.
var_dump(get_extension_funcs('zend') === get_extension_funcs('Core'));
foreach (['', 'zend', 'opcache-missing', 'unknown-extension', "json\0tail", "json\0"] as $name) {
    var_dump(extension_loaded($name), phpversion($name));
    if ($name !== 'zend') {
        var_dump(get_extension_funcs($name));
    }
    try {
        new ReflectionExtension($name);
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}

// JSON's native table is installed through its extension definition.
var_dump(json_decode(json_encode(['registered' => true]), true));
var_dump((new ReflectionFunction('json_encode'))->getExtensionName());
"#)
        .with_script()
        .fixture("reflection/module_label.inc", super::REFLECTION_MODULE_LABEL_INC.as_bytes())
        .check(b"Core,date,lexbor,openssl,pcre,sqlite3,zlib,bcmath,bz2,calendar,ctype,curl,dba,uri,json,mbstring,SPL,FFI,fileinfo,filter,ftp,gd,gettext,gmp,hash,iconv,intl,session,ldap,standard,libxml,mysqlnd,mysqli,odbc,Opcache,pcntl,PDO,pdo_dblib,pdo_mysql,PDO_ODBC,pdo_pgsql,pdo_sqlite,pgsql,Phar,posix,random,readline,Reflection,exif,shmop,SimpleXML,snmp,soap,sockets,sodium,sysvmsg,sysvsem,sysvshm,tidy,tokenizer,dom,xml,xmlreader,xmlwriter,xsl,zip\nOpcache\nstring(4) \"Core\"\nbool(true)\nbool(true)\nstring(4) \"Core\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"date\"\nbool(true)\nbool(true)\nstring(4) \"date\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"lexbor\"\nbool(true)\nbool(true)\nstring(6) \"lexbor\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"openssl\"\nbool(true)\nbool(true)\nstring(7) \"openssl\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"pcre\"\nbool(true)\nbool(true)\nstring(4) \"pcre\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"sqlite3\"\nbool(true)\nbool(true)\nstring(7) \"sqlite3\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"zlib\"\nbool(true)\nbool(true)\nstring(4) \"zlib\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"bcmath\"\nbool(true)\nbool(true)\nstring(6) \"bcmath\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"bz2\"\nbool(true)\nbool(true)\nstring(3) \"bz2\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"calendar\"\nbool(true)\nbool(true)\nstring(8) \"calendar\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"ctype\"\nbool(true)\nbool(true)\nstring(5) \"ctype\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"curl\"\nbool(true)\nbool(true)\nstring(4) \"curl\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"dba\"\nbool(true)\nbool(true)\nstring(3) \"dba\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"uri\"\nbool(true)\nbool(true)\nstring(3) \"uri\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"json\"\nbool(true)\nbool(true)\nstring(4) \"json\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"mbstring\"\nbool(true)\nbool(true)\nstring(8) \"mbstring\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"SPL\"\nbool(true)\nbool(true)\nstring(3) \"SPL\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"FFI\"\nbool(true)\nbool(true)\nstring(3) \"FFI\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"fileinfo\"\nbool(true)\nbool(true)\nstring(8) \"fileinfo\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"filter\"\nbool(true)\nbool(true)\nstring(6) \"filter\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"ftp\"\nbool(true)\nbool(true)\nstring(3) \"ftp\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(2) \"gd\"\nbool(true)\nbool(true)\nstring(2) \"gd\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"gettext\"\nbool(true)\nbool(true)\nstring(7) \"gettext\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"gmp\"\nbool(true)\nbool(true)\nstring(3) \"gmp\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"hash\"\nbool(true)\nbool(true)\nstring(4) \"hash\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"iconv\"\nbool(true)\nbool(true)\nstring(5) \"iconv\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"intl\"\nbool(true)\nbool(true)\nstring(4) \"intl\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"session\"\nbool(true)\nbool(true)\nstring(7) \"session\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"ldap\"\nbool(true)\nbool(true)\nstring(4) \"ldap\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"standard\"\nbool(true)\nbool(true)\nstring(8) \"standard\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"libxml\"\nbool(true)\nbool(true)\nstring(6) \"libxml\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"mysqlnd\"\nbool(true)\nbool(true)\nstring(7) \"mysqlnd\"\nbool(true)\nstring(18) \"mysqlnd 8.5.14-dev\"\nstring(18) \"mysqlnd 8.5.14-dev\"\nstring(6) \"mysqli\"\nbool(true)\nbool(true)\nstring(6) \"mysqli\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"odbc\"\nbool(true)\nbool(true)\nstring(4) \"odbc\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"Opcache\"\nbool(true)\nbool(true)\nstring(7) \"Opcache\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"pcntl\"\nbool(true)\nbool(true)\nstring(5) \"pcntl\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"PDO\"\nbool(true)\nbool(true)\nstring(3) \"PDO\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"pdo_dblib\"\nbool(true)\nbool(true)\nstring(9) \"pdo_dblib\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"pdo_mysql\"\nbool(true)\nbool(true)\nstring(9) \"pdo_mysql\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"PDO_ODBC\"\nbool(true)\nbool(true)\nstring(8) \"PDO_ODBC\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"pdo_pgsql\"\nbool(true)\nbool(true)\nstring(9) \"pdo_pgsql\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(10) \"pdo_sqlite\"\nbool(true)\nbool(true)\nstring(10) \"pdo_sqlite\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"pgsql\"\nbool(true)\nbool(true)\nstring(5) \"pgsql\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"Phar\"\nbool(true)\nbool(true)\nstring(4) \"Phar\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"posix\"\nbool(true)\nbool(true)\nstring(5) \"posix\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"random\"\nbool(true)\nbool(true)\nstring(6) \"random\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(8) \"readline\"\nbool(true)\nbool(true)\nstring(8) \"readline\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(10) \"Reflection\"\nbool(true)\nbool(true)\nstring(10) \"Reflection\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"exif\"\nbool(true)\nbool(true)\nstring(4) \"exif\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(5) \"shmop\"\nbool(true)\nbool(true)\nstring(5) \"shmop\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"SimpleXML\"\nbool(true)\nbool(true)\nstring(9) \"SimpleXML\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"snmp\"\nbool(true)\nbool(true)\nstring(4) \"snmp\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"soap\"\nbool(true)\nbool(true)\nstring(4) \"soap\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"sockets\"\nbool(true)\nbool(true)\nstring(7) \"sockets\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(6) \"sodium\"\nbool(true)\nbool(true)\nstring(6) \"sodium\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"sysvmsg\"\nbool(true)\nbool(true)\nstring(7) \"sysvmsg\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"sysvsem\"\nbool(true)\nbool(true)\nstring(7) \"sysvsem\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(7) \"sysvshm\"\nbool(true)\nbool(true)\nstring(7) \"sysvshm\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(4) \"tidy\"\nbool(true)\nbool(true)\nstring(4) \"tidy\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"tokenizer\"\nbool(true)\nbool(true)\nstring(9) \"tokenizer\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"dom\"\nbool(true)\nbool(true)\nstring(3) \"dom\"\nbool(true)\nstring(8) \"20031129\"\nstring(8) \"20031129\"\nstring(3) \"xml\"\nbool(true)\nbool(true)\nstring(3) \"xml\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"xmlreader\"\nbool(true)\nbool(true)\nstring(9) \"xmlreader\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(9) \"xmlwriter\"\nbool(true)\nbool(true)\nstring(9) \"xmlwriter\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"xsl\"\nbool(true)\nbool(true)\nstring(3) \"xsl\"\nbool(true)\nstring(10) \"8.5.14-dev\"\nstring(10) \"8.5.14-dev\"\nstring(3) \"zip\"\nbool(true)\nbool(true)\nstring(3) \"zip\"\nbool(true)\nstring(6) \"1.22.8\"\nstring(6) \"1.22.8\"\nbool(true)\nbool(false)\nbool(false)\nbool(false)\nExtension \"\" does not exist\nbool(false)\nbool(false)\nExtension \"zend\" does not exist\nbool(false)\nbool(false)\nbool(false)\nExtension \"opcache-missing\" does not exist\nbool(false)\nbool(false)\nbool(false)\nExtension \"unknown-extension\" does not exist\nbool(false)\nstring(10) \"8.5.14-dev\"\nbool(false)\nExtension \"json\0tail\" does not exist\nbool(false)\nstring(10) \"8.5.14-dev\"\nbool(false)\nExtension \"json\0\" does not exist\narray(1) {\n  [\"registered\"]=>\n  bool(true)\n}\nstring(4) \"json\"\n", 0);
}

#[test]
fn extension_surface() {
    super::Case::new("reflection/extension_surface.php", r#"<?php
// ReflectionExtension: version, dependencies, class/function/constant
// enumeration in registration order, INI entries and __toString.
$e = new ReflectionExtension('reflection');
var_dump($e->getVersion());
var_dump($e->isPersistent(), $e->isTemporary());
var_dump($e->getDependencies());
var_dump((new ReflectionExtension('standard'))->getDependencies());
$names = $e->getClassNames();
var_dump($names[0], $names[5], count($names));
$classes = $e->getClasses();
var_dump($classes['ReflectionClass']->getName());
$s = new ReflectionExtension('standard');
var_dump($s->getConstants()['CONNECTION_NORMAL']);
var_dump($s->getFunctions()['sleep']->getName());
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);
echo (string)new ReflectionExtension('reflection'), "\n";
"#)
        .check(r#"string(10) "8.5.14-dev"
bool(true)
bool(false)
array(0) {
}
array(2) {
  ["uri"]=>
  string(8) "Required"
  ["session"]=>
  string(8) "Optional"
}
string(19) "ReflectionException"
string(19) "ReflectionGenerator"
int(26)
string(15) "ReflectionClass"
int(0)
string(5) "sleep"
NULL
Extension [ <persistent> extension #47 Reflection version 8.5.14-dev ] {

  - Classes [26] {
    Class [ <internal:Reflection> class ReflectionException extends Exception implements Throwable, Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [4] {
        Property [ protected $message = '' ]
        Property [ protected $code = 0 ]
        Property [ protected string $file = '' ]
        Property [ protected int $line = 0 ]
      }

      - Methods [10] {
        Method [ <internal:Core, inherits Exception, ctor> public method __construct ] {

          - Parameters [3] {
            Parameter #0 [ <optional> string $message = "" ]
            Parameter #1 [ <optional> int $code = 0 ]
            Parameter #2 [ <optional> ?Throwable $previous = null ]
          }
        }

        Method [ <internal:Core, inherits Exception> public method __wakeup ] {

          - Parameters [0] {
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getMessage ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getCode ] {

          - Parameters [0] {
          }
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getFile ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getLine ] {

          - Parameters [0] {
          }
          - Return [ int ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getTrace ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getPrevious ] {

          - Parameters [0] {
          }
          - Return [ ?Throwable ]
        }

        Method [ <internal:Core, inherits Exception, prototype Throwable> final public method getTraceAsString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Core, inherits Exception, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class Reflection ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [1] {
        Method [ <internal:Reflection> static public method getModifierNames ] {

          - Parameters [1] {
            Parameter #0 [ <required> int $modifiers ]
          }
          - Tentative return [ array ]
        }
      }

      - Properties [0] {
      }

      - Methods [0] {
      }
    }

    Interface [ <internal:Reflection> interface Reflector extends Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [1] {
        Method [ <internal:Core, inherits Stringable> abstract public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> abstract class ReflectionFunctionAbstract implements Reflector, Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [33] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isClosure ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isGenerator ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isVariadic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isStatic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getClosureThis ] {

          - Parameters [0] {
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection> public method getClosureScopeClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection> public method getClosureCalledClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection> public method getClosureUsedVariables ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getNumberOfParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method getNumberOfRequiredParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method getParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection> public method getStaticVariables ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method returnsReference ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method hasReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection> public method hasTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }

        Method [ <internal:Core, inherits Stringable> abstract public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionFunction extends ReflectionFunctionAbstract implements Stringable, Reflector ] {

      - Constants [1] {
        Constant [ public int IS_DEPRECATED ] { 2048 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [38] {
        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> Closure|string $function ]
          }
        }

        Method [ <internal:Reflection, overwrites Stringable, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method isAnonymous ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal, deprecated:Reflection> public method isDisabled ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method invoke ] {

          - Parameters [1] {
            Parameter #0 [ <optional> mixed ...$args ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method invokeArgs ] {

          - Parameters [1] {
            Parameter #0 [ <required> array $args ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method getClosure ] {

          - Parameters [0] {
          }
          - Tentative return [ Closure ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isClosure ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isGenerator ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isVariadic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isStatic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureThis ] {

          - Parameters [0] {
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureScopeClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureCalledClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureUsedVariables ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNumberOfParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNumberOfRequiredParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getStaticVariables ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method returnsReference ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method hasReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method hasTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> final class ReflectionGenerator ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [8] {
        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> Generator $generator ]
          }
        }

        Method [ <internal:Reflection> public method getExecutingLine ] {

          - Parameters [0] {
          }
          - Return [ int ]
        }

        Method [ <internal:Reflection> public method getExecutingFile ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getTrace ] {

          - Parameters [1] {
            Parameter #0 [ <optional> int $options = DEBUG_BACKTRACE_PROVIDE_OBJECT ]
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method getFunction ] {

          - Parameters [0] {
          }
          - Return [ ReflectionFunctionAbstract ]
        }

        Method [ <internal:Reflection> public method getThis ] {

          - Parameters [0] {
          }
          - Return [ ?object ]
        }

        Method [ <internal:Reflection> public method getExecutingGenerator ] {

          - Parameters [0] {
          }
          - Return [ Generator ]
        }

        Method [ <internal:Reflection> public method isClosed ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionParameter implements Stringable, Reflector ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [23] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> $function ]
            Parameter #1 [ <required> string|int $param ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method isPassedByReference ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method canBePassedByValue ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getDeclaringFunction ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionFunctionAbstract ]
        }

        Method [ <internal:Reflection> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal, deprecated:Reflection> public method getClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection> public method hasType ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getType ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionType ]
        }

        Method [ <internal, deprecated:Reflection> public method isArray ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal, deprecated:Reflection> public method isCallable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method allowsNull ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getPosition ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method isOptional ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isDefaultValueAvailable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getDefaultValue ] {

          - Parameters [0] {
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method isDefaultValueConstant ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getDefaultValueConstantName ] {

          - Parameters [0] {
          }
          - Tentative return [ ?string ]
        }

        Method [ <internal:Reflection> public method isVariadic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPromoted ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> abstract class ReflectionType implements Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [3] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method allowsNull ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionNamedType extends ReflectionType implements Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [4] {
        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method isBuiltin ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionType> public method allowsNull ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionType, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionUnionType extends ReflectionType implements Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [3] {
        Method [ <internal:Reflection> public method getTypes ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionType> public method allowsNull ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionType, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionIntersectionType extends ReflectionType implements Stringable ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [3] {
        Method [ <internal:Reflection> public method getTypes ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionType> public method allowsNull ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionType, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionMethod extends ReflectionFunctionAbstract implements Stringable, Reflector ] {

      - Constants [6] {
        Constant [ public int IS_STATIC ] { 16 }
        Constant [ public int IS_PUBLIC ] { 1 }
        Constant [ public int IS_PROTECTED ] { 2 }
        Constant [ public int IS_PRIVATE ] { 4 }
        Constant [ public int IS_ABSTRACT ] { 64 }
        Constant [ public int IS_FINAL ] { 32 }
      }

      - Static properties [0] {
      }

      - Static methods [1] {
        Method [ <internal:Reflection> static public method createFromMethodName ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $method ]
          }
          - Return [ static ]
        }
      }

      - Properties [2] {
        Property [ public string $name ]
        Property [ public string $class ]
      }

      - Methods [48] {
        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> object|string $objectOrMethod ]
            Parameter #1 [ <optional> ?string $method = null ]
          }
        }

        Method [ <internal:Reflection, overwrites Stringable, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method isPublic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPrivate ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isProtected ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isAbstract ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isFinal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isDestructor ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getClosure ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?object $object = null ]
          }
          - Tentative return [ Closure ]
        }

        Method [ <internal:Reflection> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method invoke ] {

          - Parameters [2] {
            Parameter #0 [ <required> ?object $object ]
            Parameter #1 [ <optional> mixed ...$args ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method invokeArgs ] {

          - Parameters [2] {
            Parameter #0 [ <required> ?object $object ]
            Parameter #1 [ <required> array $args ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass ]
        }

        Method [ <internal:Reflection> public method getPrototype ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionMethod ]
        }

        Method [ <internal:Reflection> public method hasPrototype ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal, deprecated:Reflection> public method setAccessible ] {

          - Parameters [1] {
            Parameter #0 [ <required> bool $accessible ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isClosure ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isGenerator ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isVariadic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method isStatic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureThis ] {

          - Parameters [0] {
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureScopeClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureCalledClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getClosureUsedVariables ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNumberOfParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getNumberOfRequiredParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getParameters ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getStaticVariables ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method returnsReference ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method hasReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getReturnType ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method hasTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getTentativeReturnType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection, inherits ReflectionFunctionAbstract> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionClass implements Stringable, Reflector ] {

      - Constants [6] {
        Constant [ public int IS_IMPLICIT_ABSTRACT ] { 16 }
        Constant [ public int IS_EXPLICIT_ABSTRACT ] { 64 }
        Constant [ public int IS_FINAL ] { 32 }
        Constant [ public int IS_READONLY ] { 65536 }
        Constant [ public int SKIP_INITIALIZATION_ON_SERIALIZE ] { 8 }
        Constant [ public int SKIP_DESTRUCTOR ] { 16 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [64] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> object|string $objectOrClass ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isAnonymous ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isInstantiable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isCloneable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionMethod ]
        }

        Method [ <internal:Reflection> public method hasMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionMethod ]
        }

        Method [ <internal:Reflection> public method getMethods ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method hasProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionProperty ]
        }

        Method [ <internal:Reflection> public method getProperties ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method hasConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getReflectionConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method getReflectionConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionClassConstant|false ]
        }

        Method [ <internal:Reflection> public method getInterfaces ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getInterfaceNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method isInterface ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getTraits ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getTraitNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getTraitAliases ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method isTrait ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isEnum ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isAbstract ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isFinal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isReadOnly ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method isInstance ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method newInstance ] {

          - Parameters [1] {
            Parameter #0 [ <optional> mixed ...$args ]
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection> public method newInstanceWithoutConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection> public method newInstanceArgs ] {

          - Parameters [1] {
            Parameter #0 [ <optional> array $args = [] ]
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection> public method newLazyGhost ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $initializer ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection> public method newLazyProxy ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $factory ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection> public method resetAsLazyGhost ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $initializer ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method resetAsLazyProxy ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $factory ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method initializeLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection> public method isUninitializedLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method markLazyObjectAsInitialized ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection> public method getLazyInitializer ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ ?callable ]
        }

        Method [ <internal:Reflection> public method getParentClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass|false ]
        }

        Method [ <internal:Reflection> public method isSubclassOf ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $class ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getStaticProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <optional> mixed $default = <default> ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method setStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <required> mixed $value ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection> public method getDefaultProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method isIterable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isIterateable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method implementsInterface ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $interface ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionObject extends ReflectionClass implements Reflector, Stringable ] {

      - Constants [6] {
        Constant [ public int IS_IMPLICIT_ABSTRACT ] { 16 }
        Constant [ public int IS_EXPLICIT_ABSTRACT ] { 64 }
        Constant [ public int IS_FINAL ] { 32 }
        Constant [ public int IS_READONLY ] { 65536 }
        Constant [ public int SKIP_INITIALIZATION_ON_SERIALIZE ] { 8 }
        Constant [ public int SKIP_DESTRUCTOR ] { 16 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [63] {
        Method [ <internal:Reflection, overwrites ReflectionClass, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
        }

        Method [ <internal:Reflection, inherits ReflectionClass, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isAnonymous ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInstantiable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isCloneable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionMethod ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionMethod ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getMethods ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionProperty ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getProperties ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getReflectionConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getReflectionConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionClassConstant|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getInterfaces ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getInterfaceNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInterface ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraits ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraitNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraitAliases ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isTrait ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isEnum ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isAbstract ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isFinal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isReadOnly ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInstance ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstance ] {

          - Parameters [1] {
            Parameter #0 [ <optional> mixed ...$args ]
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstanceWithoutConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstanceArgs ] {

          - Parameters [1] {
            Parameter #0 [ <optional> array $args = [] ]
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newLazyGhost ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $initializer ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newLazyProxy ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $factory ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method resetAsLazyGhost ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $initializer ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method resetAsLazyProxy ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $factory ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method initializeLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isUninitializedLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method markLazyObjectAsInitialized ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getLazyInitializer ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ ?callable ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getParentClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isSubclassOf ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $class ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStaticProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <optional> mixed $default = <default> ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method setStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <required> mixed $value ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getDefaultProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isIterable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isIterateable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method implementsInterface ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $interface ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionProperty implements Stringable, Reflector ] {

      - Constants [10] {
        Constant [ public int IS_STATIC ] { 16 }
        Constant [ public int IS_READONLY ] { 128 }
        Constant [ public int IS_PUBLIC ] { 1 }
        Constant [ public int IS_PROTECTED ] { 2 }
        Constant [ public int IS_PRIVATE ] { 4 }
        Constant [ public int IS_ABSTRACT ] { 64 }
        Constant [ public int IS_PROTECTED_SET ] { 2048 }
        Constant [ public int IS_PRIVATE_SET ] { 4096 }
        Constant [ public int IS_VIRTUAL ] { 512 }
        Constant [ public int IS_FINAL ] { 32 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [2] {
        Property [ public string $name ]
        Property [ public string $class ]
      }

      - Methods [40] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> object|string $class ]
            Parameter #1 [ <required> string $property ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getMangledName ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getValue ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?object $object = null ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method setValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> mixed $objectOrValue ]
            Parameter #1 [ <optional> mixed $value = <default> ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection> public method getRawValue ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ mixed ]
        }

        Method [ <internal:Reflection> public method setRawValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> mixed $value ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method setRawValueWithoutLazyInitialization ] {

          - Parameters [2] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> mixed $value ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method skipLazyInitialization ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection> public method isLazy ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isInitialized ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?object $object = null ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPublic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPrivate ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isProtected ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPrivateSet ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isProtectedSet ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isStatic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isReadOnly ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isDefault ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isDynamic ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isAbstract ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isVirtual ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isPromoted ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass ]
        }

        Method [ <internal:Reflection> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal, deprecated:Reflection> public method setAccessible ] {

          - Parameters [1] {
            Parameter #0 [ <required> bool $accessible ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection> public method getType ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection> public method getSettableType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }

        Method [ <internal:Reflection> public method hasType ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method hasDefaultValue ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getDefaultValue ] {

          - Parameters [0] {
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method hasHooks ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getHooks ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method hasHook ] {

          - Parameters [1] {
            Parameter #0 [ <required> PropertyHookType $type ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getHook ] {

          - Parameters [1] {
            Parameter #0 [ <required> PropertyHookType $type ]
          }
          - Return [ ?ReflectionMethod ]
        }

        Method [ <internal:Reflection> public method isFinal ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionClassConstant implements Stringable, Reflector ] {

      - Constants [4] {
        Constant [ public int IS_PUBLIC ] { 1 }
        Constant [ public int IS_PROTECTED ] { 2 }
        Constant [ public int IS_PRIVATE ] { 4 }
        Constant [ public int IS_FINAL ] { 32 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [2] {
        Property [ public string $name ]
        Property [ public string $class ]
      }

      - Methods [17] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> object|string $class ]
            Parameter #1 [ <required> string $constant ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getValue ] {

          - Parameters [0] {
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection> public method isPublic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isPrivate ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isProtected ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isFinal ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass ]
        }

        Method [ <internal:Reflection> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method isEnumCase ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method hasType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionExtension implements Stringable, Reflector ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [14] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getVersion ] {

          - Parameters [0] {
          }
          - Tentative return [ ?string ]
        }

        Method [ <internal:Reflection> public method getFunctions ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getConstants ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getINIEntries ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getClasses ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getClassNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method getDependencies ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection> public method info ] {

          - Parameters [0] {
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection> public method isPersistent ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection> public method isTemporary ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionZendExtension implements Stringable, Reflector ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [8] {
        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getVersion ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getAuthor ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getURL ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection> public method getCopyright ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }
      }
    }

    Class [ <internal:Reflection> final class ReflectionReference ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [1] {
        Method [ <internal:Reflection> static public method fromArrayElement ] {

          - Parameters [2] {
            Parameter #0 [ <required> array $array ]
            Parameter #1 [ <required> string|int $key ]
          }
          - Return [ ?ReflectionReference ]
        }
      }

      - Properties [0] {
      }

      - Methods [3] {
        Method [ <internal:Reflection> public method getId ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> private method __construct ] {

          - Parameters [0] {
          }
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionAttribute implements Stringable, Reflector ] {

      - Constants [1] {
        Constant [ public int IS_INSTANCEOF ] { 2 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [8] {
        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getTarget ] {

          - Parameters [0] {
          }
          - Return [ int ]
        }

        Method [ <internal:Reflection> public method isRepeated ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getArguments ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method newInstance ] {

          - Parameters [0] {
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> private method __clone ] {

          - Parameters [0] {
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, ctor> private method __construct ] {

          - Parameters [0] {
          }
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionEnum extends ReflectionClass implements Reflector, Stringable ] {

      - Constants [6] {
        Constant [ public int IS_IMPLICIT_ABSTRACT ] { 16 }
        Constant [ public int IS_EXPLICIT_ABSTRACT ] { 64 }
        Constant [ public int IS_FINAL ] { 32 }
        Constant [ public int IS_READONLY ] { 65536 }
        Constant [ public int SKIP_INITIALIZATION_ON_SERIALIZE ] { 8 }
        Constant [ public int SKIP_DESTRUCTOR ] { 16 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [68] {
        Method [ <internal:Reflection, overwrites ReflectionClass, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> object|string $objectOrClass ]
          }
        }

        Method [ <internal:Reflection> public method hasCase ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getCase ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Return [ ReflectionEnumUnitCase ]
        }

        Method [ <internal:Reflection> public method getCases ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection> public method isBacked ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getBackingType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionNamedType ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInternal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isUserDefined ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isAnonymous ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInstantiable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isCloneable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getFileName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStartLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getEndLine ] {

          - Parameters [0] {
          }
          - Tentative return [ int|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionMethod ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getMethod ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionMethod ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getMethods ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getProperty ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionProperty ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getProperties ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method hasConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getReflectionConstants ] {

          - Parameters [1] {
            Parameter #0 [ <optional> ?int $filter = null ]
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getReflectionConstant ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
          - Tentative return [ ReflectionClassConstant|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getInterfaces ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getInterfaceNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInterface ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraits ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraitNames ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getTraitAliases ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isTrait ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isEnum ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isAbstract ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isFinal ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isReadOnly ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isInstance ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstance ] {

          - Parameters [1] {
            Parameter #0 [ <optional> mixed ...$args ]
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstanceWithoutConstructor ] {

          - Parameters [0] {
          }
          - Tentative return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newInstanceArgs ] {

          - Parameters [1] {
            Parameter #0 [ <optional> array $args = [] ]
          }
          - Tentative return [ ?object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newLazyGhost ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $initializer ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method newLazyProxy ] {

          - Parameters [2] {
            Parameter #0 [ <required> callable $factory ]
            Parameter #1 [ <optional> int $options = 0 ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method resetAsLazyGhost ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $initializer ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method resetAsLazyProxy ] {

          - Parameters [3] {
            Parameter #0 [ <required> object $object ]
            Parameter #1 [ <required> callable $factory ]
            Parameter #2 [ <optional> int $options = 0 ]
          }
          - Return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method initializeLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isUninitializedLazyObject ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method markLazyObjectAsInitialized ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ object ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getLazyInitializer ] {

          - Parameters [1] {
            Parameter #0 [ <required> object $object ]
          }
          - Return [ ?callable ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getParentClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isSubclassOf ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $class ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStaticProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <optional> mixed $default = <default> ]
          }
          - Tentative return [ mixed ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method setStaticPropertyValue ] {

          - Parameters [2] {
            Parameter #0 [ <required> string $name ]
            Parameter #1 [ <required> mixed $value ]
          }
          - Tentative return [ void ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getDefaultProperties ] {

          - Parameters [0] {
          }
          - Tentative return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isIterable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method isIterateable ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method implementsInterface ] {

          - Parameters [1] {
            Parameter #0 [ <required> ReflectionClass|string $interface ]
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getExtension ] {

          - Parameters [0] {
          }
          - Tentative return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method inNamespace ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getShortName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClass> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionEnumUnitCase extends ReflectionClassConstant implements Reflector, Stringable ] {

      - Constants [4] {
        Constant [ public int IS_PUBLIC ] { 1 }
        Constant [ public int IS_PROTECTED ] { 2 }
        Constant [ public int IS_PRIVATE ] { 4 }
        Constant [ public int IS_FINAL ] { 32 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [2] {
        Property [ public string $name ]
        Property [ public string $class ]
      }

      - Methods [17] {
        Method [ <internal:Reflection, overwrites ReflectionClassConstant, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> object|string $class ]
            Parameter #1 [ <required> string $constant ]
          }
        }

        Method [ <internal:Reflection> public method getEnum ] {

          - Parameters [0] {
          }
          - Return [ ReflectionEnum ]
        }

        Method [ <internal:Reflection, overwrites ReflectionClassConstant, prototype ReflectionClassConstant> public method getValue ] {

          - Parameters [0] {
          }
          - Return [ UnitEnum ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isPublic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isPrivate ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isProtected ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isFinal ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isEnumCase ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method hasType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionEnumBackedCase extends ReflectionEnumUnitCase implements Stringable, Reflector ] {

      - Constants [4] {
        Constant [ public int IS_PUBLIC ] { 1 }
        Constant [ public int IS_PROTECTED ] { 2 }
        Constant [ public int IS_PRIVATE ] { 4 }
        Constant [ public int IS_FINAL ] { 32 }
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [2] {
        Property [ public string $name ]
        Property [ public string $class ]
      }

      - Methods [18] {
        Method [ <internal:Reflection, overwrites ReflectionEnumUnitCase, ctor> public method __construct ] {

          - Parameters [2] {
            Parameter #0 [ <required> object|string $class ]
            Parameter #1 [ <required> string $constant ]
          }
        }

        Method [ <internal:Reflection> public method getBackingValue ] {

          - Parameters [0] {
          }
          - Return [ string|int ]
        }

        Method [ <internal:Reflection, inherits ReflectionEnumUnitCase> public method getEnum ] {

          - Parameters [0] {
          }
          - Return [ ReflectionEnum ]
        }

        Method [ <internal:Reflection, inherits ReflectionEnumUnitCase, prototype ReflectionClassConstant> public method getValue ] {

          - Parameters [0] {
          }
          - Return [ UnitEnum ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getName ] {

          - Parameters [0] {
          }
          - Tentative return [ string ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isPublic ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isPrivate ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isProtected ] {

          - Parameters [0] {
          }
          - Tentative return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isFinal ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getModifiers ] {

          - Parameters [0] {
          }
          - Tentative return [ int ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getDeclaringClass ] {

          - Parameters [0] {
          }
          - Tentative return [ ReflectionClass ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getDocComment ] {

          - Parameters [0] {
          }
          - Tentative return [ string|false ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isEnumCase ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method hasType ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection, inherits ReflectionClassConstant> public method getType ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionType ]
        }
      }
    }

    Class [ <internal:Reflection> final class ReflectionFiber ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [0] {
      }

      - Methods [6] {
        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> Fiber $fiber ]
          }
        }

        Method [ <internal:Reflection> public method getFiber ] {

          - Parameters [0] {
          }
          - Return [ Fiber ]
        }

        Method [ <internal:Reflection> public method getExecutingFile ] {

          - Parameters [0] {
          }
          - Return [ ?string ]
        }

        Method [ <internal:Reflection> public method getExecutingLine ] {

          - Parameters [0] {
          }
          - Return [ ?int ]
        }

        Method [ <internal:Reflection> public method getCallable ] {

          - Parameters [0] {
          }
          - Return [ callable ]
        }

        Method [ <internal:Reflection> public method getTrace ] {

          - Parameters [1] {
            Parameter #0 [ <optional> int $options = DEBUG_BACKTRACE_PROVIDE_OBJECT ]
          }
          - Return [ array ]
        }
      }
    }

    Class [ <internal:Reflection> class ReflectionConstant implements Stringable, Reflector ] {

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [0] {
      }

      - Properties [1] {
        Property [ public string $name ]
      }

      - Methods [11] {
        Method [ <internal:Reflection, ctor> public method __construct ] {

          - Parameters [1] {
            Parameter #0 [ <required> string $name ]
          }
        }

        Method [ <internal:Reflection> public method getName ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getNamespaceName ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getShortName ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getValue ] {

          - Parameters [0] {
          }
          - Return [ mixed ]
        }

        Method [ <internal:Reflection> public method isDeprecated ] {

          - Parameters [0] {
          }
          - Return [ bool ]
        }

        Method [ <internal:Reflection> public method getFileName ] {

          - Parameters [0] {
          }
          - Return [ string|false ]
        }

        Method [ <internal:Reflection> public method getExtension ] {

          - Parameters [0] {
          }
          - Return [ ?ReflectionExtension ]
        }

        Method [ <internal:Reflection> public method getExtensionName ] {

          - Parameters [0] {
          }
          - Return [ string|false ]
        }

        Method [ <internal:Reflection, prototype Stringable> public method __toString ] {

          - Parameters [0] {
          }
          - Return [ string ]
        }

        Method [ <internal:Reflection> public method getAttributes ] {

          - Parameters [2] {
            Parameter #0 [ <optional> ?string $name = null ]
            Parameter #1 [ <optional> int $flags = 0 ]
          }
          - Return [ array ]
        }
      }
    }

    Enum [ <internal:Reflection> enum PropertyHookType: string implements BackedEnum, UnitEnum ] {

      - Enum cases [2] {
        Case Get = get
        Case Set = set
      }

      - Constants [0] {
      }

      - Static properties [0] {
      }

      - Static methods [3] {
        Method [ <internal:Reflection, prototype UnitEnum> static public method cases ] {

          - Parameters [0] {
          }
          - Return [ array ]
        }

        Method [ <internal:Reflection, prototype BackedEnum> static public method from ] {

          - Parameters [1] {
            Parameter #0 [ <required> string|int $value ]
          }
          - Return [ static ]
        }

        Method [ <internal:Reflection, prototype BackedEnum> static public method tryFrom ] {

          - Parameters [1] {
            Parameter #0 [ <required> string|int $value ]
          }
          - Return [ ?static ]
        }
      }

      - Properties [2] {
        Property [ public protected(set) readonly string $name ]
        Property [ public protected(set) readonly string $value ]
      }

      - Methods [0] {
      }
    }
  }
}

"#.as_bytes(), 0);
}

#[test]
fn include_parse_error() {
    super::Case::new("reflection/include_parse_error.php", r#"<?php
// A parse failure in include/require is a catchable ParseError
// (the parser throws a ParseError).
$dir = sys_get_temp_dir() . '/php-rs-incparse-' . getmypid();
@mkdir($dir);
file_put_contents("$dir/bad.php", "<?php\nclass A { if }\n");
try {
    include "$dir/bad.php";
} catch (ParseError $e) {
    // only the class matters: the ", expecting ..." clause is not reproduced
    echo get_class($e), ': ', str_starts_with($e->getMessage(), 'syntax error') ? 'syntax error' : $e->getMessage(),
        ' line ', $e->getLine(), "\n";
    echo basename($e->getFile()), "\n";
}
echo "after\n";
unlink("$dir/bad.php");
rmdir($dir);
"#)
        .check(b"ParseError: syntax error line 2\nbad.php\nafter\n", 0);
}

#[test]
fn readonly_and_ini() {
    super::Case::new("reflection/readonly_and_ini.php", r#"<?php
// `_reflection_write_property`: `name`/`class` are read-only on every
// Reflection* object (but a ReflectionExtension is not one of them).
foreach ([new ReflectionMethod('Exception', 'getMessage'), new ReflectionClass('stdClass'),
          new ReflectionProperty('stdClass', 'x') ?: null] as $r) {
    if (!$r) {
        continue;
    }
    foreach (['name', 'class'] as $prop) {
        try {
            $r->$prop = 'x';
        } catch (ReflectionException $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
// getINIEntries reports an explicitly set directive even when its C default is NULL
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);
var_dump((new ReflectionExtension('core'))->getINIEntries()['open_basedir']);
var_dump((new ReflectionExtension('standard'))->getINIEntries()['error_log']);
ini_set('user_agent', 'php');
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);
"#)
        .check(r#"
Fatal error: Uncaught ReflectionException: Property stdClass::$x does not exist in Standard input code:5
Stack trace:
#0 Standard input code(5): ReflectionProperty->__construct('stdClass', 'x')
#1 {main}
  thrown in Standard input code on line 5
"#.as_bytes(), 255);
}

#[test]
fn reflection_method_reconstruct_closure() {
    super::Case::new(
        "reflection/reflection_method_reconstruct_closure.php",
        r#"<?php
// Re-constructing a ReflectionMethod for Closure::__invoke must not retain
// what it inspects (ReflectionMethod_double_construct_closure).
function test(ReflectionMethod $r) {
    $r->__construct(function () {}, '__invoke');
}
$r = new ReflectionMethod(function () {}, '__invoke');
for ($i = 0; $i < 10; $i++) {
    test($r);
}
$before = memory_get_usage();
for ($i = 0; $i < 1000; $i++) {
    test($r);
}
$after = memory_get_usage();
var_dump($before === $after);
var_dump($r->name, $r->class);
"#,
    )
    .check(
        b"bool(true)\nstring(8) \"__invoke\"\nstring(7) \"Closure\"\n",
        0,
    );
}

#[test]
fn static_property_defaults() {
    super::Case::new(
        "reflection/static_property_defaults.php",
        super::shared::REFLECTION_STATIC_PROPERTY_DEFAULTS,
    )
    .with_script()
    .check(
        r#"bool(true)
path bool(true)
array(2) {
  [0]=>
  string(@LEN28@) "@ROOT@/tests/cases/reflection/path"
  [1]=>
  string(@LEN57@) "@SCRIPT@/name"
}
absent bool(false)
implicit bool(true)
NULL
marker bool(true)
string(19) "ChildDefaults/trait"
inherited bool(true)
array(2) {
  [0]=>
  string(9) "base/path"
  [1]=>
  string(6) "parent"
}
late bool(true)
array(1) {
  [0]=>
  string(12) "declared-tag"
}
ordinary bool(true)
int(42)
array(6) {
  ["implicit"]=>
  NULL
  ["inherited"]=>
  array(2) {
    [0]=>
    string(10) "child/path"
    [1]=>
    string(6) "parent"
  }
  ["late"]=>
  array(1) {
    [0]=>
    string(12) "declared-tag"
  }
  ["marker"]=>
  string(19) "ChildDefaults/trait"
  ["ordinary"]=>
  int(42)
  ["path"]=>
  array(2) {
    [0]=>
    string(@LEN28@) "@ROOT@/tests/cases/reflection/path"
    [1]=>
    string(@LEN57@) "@SCRIPT@/name"
  }
}
array(2) {
  [0]=>
  string(@LEN28@) "@ROOT@/tests/cases/reflection/path"
  [1]=>
  string(@LEN57@) "@SCRIPT@/name"
}
array(2) {
  [0]=>
  string(@LEN28@) "@ROOT@/tests/cases/reflection/path"
  [1]=>
  string(7) "changed"
}
array(2) {
  [0]=>
  string(7) "changed"
  [1]=>
  string(6) "parent"
}
array(1) {
  ["amount"]=>
  float(2)
}
array(1) {
  ["amount"]=>
  int(2)
}
Cannot assign int to property WrongDefault::$value of type string
"#
        .as_bytes(),
        0,
    );
}
