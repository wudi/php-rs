// The scripts fall back to C.UTF-8 and LANGUAGE on minimal Linux images.
// glibc 2.39 stopped honoring LANGUAGE for that locale (BZ 16621).
#[cfg(feature = "ext-gettext")]
fn catalog_available(_locale: &std::ffi::CStr) -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: the version string is static and the locale name is terminated.
        // Probe a private locale without changing the process locale.
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        let mut parts = version
            .to_str()
            .unwrap()
            .split('.')
            .map(|n| n.parse::<u32>().unwrap());
        if (parts.next().unwrap(), parts.next().unwrap()) >= (2, 39) {
            let handle = unsafe {
                libc::newlocale(libc::LC_ALL_MASK, _locale.as_ptr(), std::ptr::null_mut())
            };
            if handle.is_null() {
                return false;
            }
            // SAFETY: this is the private locale just allocated above.
            unsafe { libc::freelocale(handle) };
        }
    }
    true
}

#[cfg(feature = "ext-gettext")]
#[test]
fn catalog_lookup() {
    let mut expected = r#"bool(true)
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(8) "messages"
string(12) "A basic test"
string(12) "A basic test"
string(15) "no such message"
string(12) "dgettextTest"
string(16) "Produkt_switched"
string(7) "Produkt"
string(7) "Produkt"
string(7) "Produkt"
string(8) "Produkte"
string(8) "Produkte"
string(7) "Produkt"
string(8) "Produkte"
string(7) "Produkt"
string(7) "Produkt"
string(7) "Produkt"
string(8) "Produkte"
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
bool(false)
string(@LEN20@) "@ROOT@/tests/cases/gettext"
bool(true)
bool(true)
string(5) "UTF-8"
string(5) "UTF-8"
string(10) "Basic test"
"#
    .to_owned();
    if !catalog_available(c"en_US.UTF-8") {
        expected = expected
            .replace(r#"string(12) "A basic test""#, r#"string(10) "Basic test""#)
            .replace(r#"string(16) "Produkt_switched""#, r#"string(4) "item""#)
            .replace(r#"string(7) "Produkt""#, r#"string(4) "item""#)
            .replace(r#"string(8) "Produkte""#, r#"string(5) "items""#);
    }
    super::Case::new(
        "gettext/catalog_lookup.php",
        r#"<?php
// requires: gettext

// The catalogs under locale/ are the compact MO files from php-src's
// ext/gettext/tests/locale, so the reference reports the same translations.
// Minimal Linux images supply C.UTF-8 without regional locale data.
if (!setlocale(LC_ALL, 'en_US.UTF-8')) {
    setlocale(LC_ALL, 'C.UTF-8');
    putenv('LANGUAGE=en_US.UTF-8');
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
"#,
    )
    .with_script()
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest_switch.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest_switch.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest_switch.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest_switch.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/messages.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/messages.mo"
        ),
    )
    .fixture(
        "gettext/locale/fi_FI/LC_MESSAGES/messages.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/fi_FI/LC_MESSAGES/messages.mo"),
    )
    .fixture(
        "gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/en_US/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/en_US/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo"),
    )
    .check(expected.as_bytes(), 0);
}

#[cfg(feature = "ext-gettext")]
#[test]
fn errors() {
    super::Case::new("gettext/errors.php", r#"<?php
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
"#)
        .check(r#"gettext too long: ValueError: gettext(): Argument #1 ($message) is too long
_ too long: ValueError: _(): Argument #1 ($message) is too long
dgettext domain: ValueError: dgettext(): Argument #1 ($domain) is too long
dgettext msgid: ValueError: dgettext(): Argument #2 ($message) is too long
dcgettext domain: ValueError: dcgettext(): Argument #1 ($domain) is too long
dcgettext msgid: ValueError: dcgettext(): Argument #2 ($message) is too long
dcgettext LC_ALL: ValueError: dcgettext(): Argument #3 ($category) cannot be LC_ALL
ngettext singular: ValueError: ngettext(): Argument #1 ($singular) is too long
ngettext plural: ValueError: ngettext(): Argument #2 ($plural) is too long
dngettext domain: ValueError: dngettext(): Argument #1 ($domain) is too long
dngettext singular: ValueError: dngettext(): Argument #2 ($singular) is too long
dngettext plural: ValueError: dngettext(): Argument #3 ($plural) is too long
dcngettext domain: ValueError: dcngettext(): Argument #1 ($domain) is too long
dcngettext singular: ValueError: dcngettext(): Argument #2 ($singular) is too long
dcngettext plural: ValueError: dcngettext(): Argument #3 ($plural) is too long
dcngettext LC_ALL: ValueError: dcngettext(): Argument #5 ($category) cannot be LC_ALL
textdomain too long: ValueError: textdomain(): Argument #1 ($domain) is too long
textdomain zero: ValueError: textdomain(): Argument #1 ($domain) cannot be zero
textdomain empty: ValueError: textdomain(): Argument #1 ($domain) must not be empty
bindtextdomain too long: ValueError: bindtextdomain(): Argument #1 ($domain) is too long
bindtextdomain empty: ValueError: bindtextdomain(): Argument #1 ($domain) must not be empty
bindtextdomain null byte: ValueError: bindtextdomain(): Argument #1 ($domain) must not contain any null bytes
bind_textdomain_codeset too long: ValueError: bind_textdomain_codeset(): Argument #1 ($domain) is too long
bind_textdomain_codeset empty: ValueError: bind_textdomain_codeset(): Argument #1 ($domain) must not be empty
bind_textdomain_codeset false: ValueError: bind_textdomain_codeset(): Argument #1 ($domain) must not be empty
domain 1024 ok: no error
domain 1025: ValueError: bindtextdomain(): Argument #1 ($domain) is too long
msgid 4096 ok: no error
msgid 4097: ValueError: gettext(): Argument #1 ($message) is too long
gettext no args: ArgumentCountError: gettext() expects exactly 1 argument, 0 given
dgettext one arg: ArgumentCountError: dgettext() expects exactly 2 arguments, 1 given
dcngettext four args: ArgumentCountError: dcngettext() expects exactly 5 arguments, 4 given
textdomain two args: ArgumentCountError: textdomain() expects at most 1 argument, 2 given
string(3) "123"
string(1) "1"
string(8) "messages"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-gettext")]
#[test]
fn extension() {
    super::Case::new(
        "gettext/extension.php",
        r#"<?php
// requires: gettext

// ---- the module surface
var_dump(extension_loaded('gettext'));
var_dump(extension_loaded('GetText'));
var_dump(phpversion('gettext'));
var_dump(in_array('gettext', get_loaded_extensions(), true));

// `get_extension_funcs()` lists ext_functions in registration order, which is
// also the order ReflectionExtension::getFunctions() uses
var_dump(get_extension_funcs('gettext'));
var_dump(array_keys((new ReflectionExtension('gettext'))->getFunctions()));
var_dump((new ReflectionExtension('gettext'))->getVersion());
var_dump((new ReflectionExtension('gettext'))->info());

// the extension record: module number, function list and MINFO table
echo new ReflectionExtension('gettext'), "\n";

// ---- reflection reports each function's owning module and registered signature
foreach (get_extension_funcs('gettext') as $name) {
    $r = new ReflectionFunction($name);
    printf(
        "%s: %s %d/%d %s\n",
        $name,
        $r->getExtensionName(),
        $r->getNumberOfParameters(),
        $r->getNumberOfRequiredParameters(),
        $r->getReturnType()
    );
}

// `_` is an alias of gettext() under its own name
echo new ReflectionFunction('_'), "\n";
var_dump((new ReflectionFunction('_'))->getParameters()[0]->getName());
var_dump((new ReflectionFunction('textdomain'))->getParameters()[0]->allowsNull());
var_dump((new ReflectionFunction('bindtextdomain'))->getParameters()[1]->allowsNull());
var_dump((new ReflectionFunction('bind_textdomain_codeset'))->getParameters()[1]->allowsNull());
var_dump((new ReflectionFunction('dcngettext'))->getParameters()[4]->getName());

// Check function ownership against a module present in minimal builds too.
var_dump(in_array('gettext', get_extension_funcs('standard'), true));
"#,
    )
    .check(
        r#"bool(true)
bool(true)
string(10) "8.5.14-dev"
bool(true)
array(10) {
  [0]=>
  string(10) "textdomain"
  [1]=>
  string(7) "gettext"
  [2]=>
  string(1) "_"
  [3]=>
  string(8) "dgettext"
  [4]=>
  string(9) "dcgettext"
  [5]=>
  string(14) "bindtextdomain"
  [6]=>
  string(8) "ngettext"
  [7]=>
  string(9) "dngettext"
  [8]=>
  string(10) "dcngettext"
  [9]=>
  string(23) "bind_textdomain_codeset"
}
array(10) {
  [0]=>
  string(10) "textdomain"
  [1]=>
  string(7) "gettext"
  [2]=>
  string(1) "_"
  [3]=>
  string(8) "dgettext"
  [4]=>
  string(9) "dcgettext"
  [5]=>
  string(14) "bindtextdomain"
  [6]=>
  string(8) "ngettext"
  [7]=>
  string(9) "dngettext"
  [8]=>
  string(10) "dcngettext"
  [9]=>
  string(23) "bind_textdomain_codeset"
}
string(10) "8.5.14-dev"

gettext

GetText Support => enabled
NULL
Extension [ <persistent> extension #22 gettext version 8.5.14-dev ] {

  - Functions {
    Function [ <internal:gettext> function textdomain ] {

      - Parameters [1] {
        Parameter #0 [ <optional> ?string $domain = null ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function gettext ] {

      - Parameters [1] {
        Parameter #0 [ <required> string $message ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function _ ] {

      - Parameters [1] {
        Parameter #0 [ <required> string $message ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function dgettext ] {

      - Parameters [2] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <required> string $message ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function dcgettext ] {

      - Parameters [3] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <required> string $message ]
        Parameter #2 [ <required> int $category ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function bindtextdomain ] {

      - Parameters [2] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <optional> ?string $directory = null ]
      }
      - Return [ string|false ]
    }
    Function [ <internal:gettext> function ngettext ] {

      - Parameters [3] {
        Parameter #0 [ <required> string $singular ]
        Parameter #1 [ <required> string $plural ]
        Parameter #2 [ <required> int $count ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function dngettext ] {

      - Parameters [4] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <required> string $singular ]
        Parameter #2 [ <required> string $plural ]
        Parameter #3 [ <required> int $count ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function dcngettext ] {

      - Parameters [5] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <required> string $singular ]
        Parameter #2 [ <required> string $plural ]
        Parameter #3 [ <required> int $count ]
        Parameter #4 [ <required> int $category ]
      }
      - Return [ string ]
    }
    Function [ <internal:gettext> function bind_textdomain_codeset ] {

      - Parameters [2] {
        Parameter #0 [ <required> string $domain ]
        Parameter #1 [ <optional> ?string $codeset = null ]
      }
      - Return [ string|false ]
    }
  }
}

textdomain: gettext 1/0 string
gettext: gettext 1/1 string
_: gettext 1/1 string
dgettext: gettext 2/2 string
dcgettext: gettext 3/3 string
bindtextdomain: gettext 2/1 string|false
ngettext: gettext 3/3 string
dngettext: gettext 4/4 string
dcngettext: gettext 5/5 string
bind_textdomain_codeset: gettext 2/1 string|false
Function [ <internal:gettext> function _ ] {

  - Parameters [1] {
    Parameter #0 [ <required> string $message ]
  }
  - Return [ string ]
}

string(7) "message"
bool(true)
bool(true)
bool(true)
string(8) "category"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-gettext")]
#[test]
fn locale_switch() {
    let basic = if catalog_available(c"fi_FI") {
        "Perustesti"
    } else {
        "Basic test"
    };
    let de = if catalog_available(c"de_DE") {
        "hallo"
    } else {
        "hello"
    };
    let fr = if catalog_available(c"fr_FR") {
        "salut"
    } else {
        "hello"
    };
    let expected = format!(
        r#"string(@LEN27@) "@ROOT@/tests/cases/gettext/locale"
string(8) "messages"
string(10) "{basic}"
string(5) "UTF-8"
string(10) "{basic}"
de_DE={de}
fr_FR={fr}
en_US=hello
"#
    );
    super::Case::new(
        "gettext/locale_switch.php",
        r#"<?php
// requires: gettext

// ---- change the domain's output charset after loading the catalog
$locale = __DIR__ . '/locale';
if (!setlocale(LC_ALL, 'fi_FI')) {
    setlocale(LC_ALL, 'C.UTF-8');
    putenv('LANGUAGE=fi_FI');
}
putenv('LC_ALL=fi_FI');
var_dump(bindtextdomain('messages', $locale));
var_dump(textdomain('messages'));
var_dump(gettext('Basic test'));
var_dump(bind_textdomain_codeset('messages', 'UTF-8'));
var_dump(gettext('Basic test'));

// ---- switching locale inside one script re-reads the catalog (bug #66267);
// the 66265 tree has one catalog per locale
$switch = __DIR__ . '/locale/switch';
if (is_dir($switch)) {
    foreach (['de_DE', 'fr_FR', 'en_US'] as $l) {
        putenv("LC_ALL=$l");
        putenv("LANGUAGE");
        if (!setlocale(LC_ALL, $l)) {
            setlocale(LC_ALL, 'C.UTF-8');
            putenv("LANGUAGE=$l");
        }
        bindtextdomain('domain', $switch);
        textdomain('domain');
        echo $l, '=', _('hello'), "\n";
    }
}

setlocale(LC_ALL, 'C');
"#,
    )
    .with_script()
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest_switch.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dgettextTest_switch.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest_switch.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dgettextTest_switch.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/messages.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/messages.mo"
        ),
    )
    .fixture(
        "gettext/locale/fi_FI/LC_MESSAGES/messages.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/fi_FI/LC_MESSAGES/messages.mo"),
    )
    .fixture(
        "gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/en_US/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/en_US/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo"),
    )
    .check(expected.as_bytes(), 0);
}

#[cfg(feature = "ext-gettext")]
#[test]
fn languages() {
    let expected = if catalog_available(c"en_US.UTF-8") {
        r#"string(5) "hallo"
string(4) "item"
string(5) "items"
string(5) "salut"
string(4) "item"
string(5) "items"
string(5) "hello"
string(4) "item"
string(5) "items"
string(5) "hello"
string(8) "cProdukt"
string(8) "Produkte"
"#
        .to_owned()
    } else {
        "string(5) \"hello\"\nstring(4) \"item\"\nstring(5) \"items\"\n".repeat(4)
    };
    super::Case::new(
        "gettext/languages.php",
        r#"<?php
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
"#,
    )
    .with_script()
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_CTYPE/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo",
        include_bytes!(
            "../../../../tests/cases/gettext/locale/en_US.UTF-8/LC_MESSAGES/dngettextTest.mo"
        ),
    )
    .fixture(
        "gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/de_DE/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/en_US/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/en_US/LC_MESSAGES/domain.mo"),
    )
    .fixture(
        "gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo",
        include_bytes!("../../../../tests/cases/gettext/locale/switch/fr_FR/LC_MESSAGES/domain.mo"),
    )
    .check(expected.as_bytes(), 0);
}

#[cfg(feature = "ext-gettext")]
#[test]
fn plural_catalog() {
    let per_domain: &[u8] = if catalog_available(c"en_US.UTF-8") {
        b"string(4) \"plus\"\n\
string(6) \"p\xc3\xaache\"\n\
string(4) \"deux\"\n\
string(4) \"plus\"\n\
string(4) \"deux\"\n\
string(4) \"plus\"\n\
string(6) \"p\xc3\xaache\"\n\
string(5) \"caf\xc3\xa9\"\n\
string(11) \"miss\x00suffix\"\n\
string(4) \"many\"\n\
string(10) \"636166c3a9\"\n\
string(8) \"636166e9\"\n"
    } else {
        b"string(5) \"other\"\n\
string(5) \"fruit\"\n\
string(5) \"other\"\n\
string(5) \"other\"\n\
string(5) \"other\"\n\
string(5) \"other\"\n\
string(13) \"fruit\x00ignored\"\n\
string(4) \"many\"\n\
string(11) \"miss\x00suffix\"\n\
string(4) \"many\"\n\
string(12) \"73696e676c65\"\n\
string(12) \"73696e676c65\"\n"
    };
    let mut expected = per_domain.repeat(2);
    expected.extend_from_slice(b"string(6) \"single\"\n");
    super::Case::new(
        "gettext/plural_catalog.php",
        r#"<?php
// requires: gettext
if (!setlocale(LC_ALL, 'en_US.UTF-8', 'C.UTF-8')) {
    echo "skip: no UTF-8 locale\n";
    return;
}
putenv('LC_ALL=en_US.UTF-8');
putenv('LANGUAGE=zz_ZZ.UTF-8:fr_FR.UTF-8');
$root = sys_get_temp_dir() . '/phprs-mo-' . bin2hex(random_bytes(8));
$dir = "$root/fr/LC_MESSAGES";
mkdir($dir, 0700, true);
function catalog($order) {
    $keys = ["", "fruit\0fruits", "single"];
    $values = [
        "Content-Type: text/plain; charset=ISO-8859-1\nPlural-Forms: nplurals=3; plural=n==1 ? 0 : n%10==2 && n%100!=12 ? 1 : 2;\n",
        "p\xeache\0deux\0plus", "caf\xe9"
    ];
    $header = pack($order . '*', 0x950412de, 0, 3, 28, 52, 0, 0);
    $data = "";
    foreach ([$keys, $values] as $table) {
        foreach ($table as $text) {
            $header .= pack($order . '*', strlen($text), 76 + strlen($data));
            $data .= $text . "\0";
        }
    }
    return $header . $data;
}
foreach (["V","N"] as $domain) {
    file_put_contents("$dir/$domain.mo", catalog($domain));
    bindtextdomain($domain, $root);
    textdomain($domain);
    bind_textdomain_codeset($domain, "UTF-8");
    foreach ([0,1,2,12,22,-1] as $n) {
        var_dump(ngettext("fruit", "other", $n));
    }
    var_dump(_("fruit\0ignored"), ngettext('single','many',2));
    var_dump(gettext("miss\0suffix"), ngettext("miss\0suffix", "many\0suffix", 2));
    var_dump(bin2hex(gettext("single")));
    bind_textdomain_codeset($domain, "ISO-8859-1");
    var_dump(bin2hex(gettext("single")));
    unlink("$dir/$domain.mo");
}
file_put_contents("$dir/bad.mo", substr(catalog("V"), 0, 40));
bindtextdomain('bad', $root);
var_dump(dgettext('bad', 'single'));
unlink("$dir/bad.mo");
rmdir($dir);
rmdir("$root/fr");
rmdir($root);
"#,
    )
    .check(&expected, 0);
}
