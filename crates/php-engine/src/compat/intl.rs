#[cfg(feature = "ext-intl")]
#[test]
fn calendar_preferences() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(18) "buddhist gregorian"
int(0)
string(176) "buddhist gregorian japanese roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
string(18) "buddhist gregorian"
int(0)
string(176) "buddhist gregorian japanese roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
string(18) "buddhist gregorian"
int(0)
string(176) "buddhist gregorian japanese roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
string(52) "persian gregorian islamic islamic-civil islamic-tbla"
int(0)
string(176) "persian gregorian islamic islamic-civil islamic-tbla japanese buddhist roc hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-rgsa"
int(0)
string(52) "persian gregorian islamic islamic-civil islamic-tbla"
int(0)
string(176) "persian gregorian islamic islamic-civil islamic-tbla japanese buddhist roc hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-rgsa"
int(0)
string(18) "buddhist gregorian"
int(0)
string(176) "buddhist gregorian japanese roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
string(52) "persian gregorian islamic islamic-civil islamic-tbla"
int(0)
string(176) "persian gregorian islamic islamic-civil islamic-tbla japanese buddhist roc hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-rgsa"
int(0)
string(52) "persian gregorian islamic islamic-civil islamic-tbla"
int(0)
string(176) "persian gregorian islamic islamic-civil islamic-tbla japanese buddhist roc hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-rgsa"
int(0)
string(18) "buddhist gregorian"
int(0)
string(176) "buddhist gregorian japanese roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
bool(false)
int(1)
bool(false)
int(1)
bool(false)
int(1)
bool(false)
int(1)
string(9) "gregorian"
int(0)
string(176) "gregorian japanese buddhist roc persian islamic-civil islamic hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-tbla islamic-rgsa"
int(0)
bool(false)
int(1)
bool(false)
int(1)
string(52) "persian gregorian islamic islamic-civil islamic-tbla"
int(0)
string(176) "persian gregorian islamic islamic-civil islamic-tbla japanese buddhist roc hebrew chinese indian coptic ethiopic ethiopic-amete-alem iso8601 dangi islamic-umalqura islamic-rgsa"
int(0)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn converter_callback_clone() {
    super::assert_php(
        r#"<?php
// requires: intl

class CloneTrackingConverter extends UConverter
{
    public int $cloneEvents = 0;

    public function toUCallback(int $reason, string $source, string $codeUnits, &$error): string|int|array|null
    {
        if ($reason === self::REASON_CLONE) {
            echo $this->getSourceEncoding(), "\n";
            $this->cloneEvents++;
        }
        return parent::toUCallback($reason, $source, $codeUnits, $error);
    }
}

$original = new CloneTrackingConverter('ascii', 'utf-8');
$copy = clone $original;
var_dump($original->cloneEvents, $copy->cloneEvents);
var_dump(bin2hex($copy->convert("a\xc1\xa1b")));

$uninitialized = (new ReflectionClass(UConverter::class))->newInstanceWithoutConstructor();
try {
    clone $uninitialized;
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
"#,
        b"UTF-8\nUTF-8\nint(2)\nint(2)\nstring(16) \"61efbfbdefbfbd62\"\nFailed to clone UConverter\n",
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn converter_legacy_single_byte() {
    super::assert_php(
        r#"<?php
// requires: intl
$bytes = implode('', array_map(chr(...), range(0, 255)));
foreach (['ibm-5348_P100-1997', 'latin2', 'CP437', 'ibm-37', 'gsm-03.38-2009'] as $name) {
    $converter = new UConverter('UTF-8', $name);
    $decoded = $converter->convert($bytes);
    echo $converter->getSourceEncoding(), ' ', $converter->getSourceType(), ' ';
    echo hash('sha256', $decoded), ' ', hash('sha256', $converter->convert($decoded, true)), "\n";
    echo bin2hex(UConverter::transcode("é☃\u{200B}", $name, 'UTF-8', ['to_subst' => '?'])), "\n";
}
echo bin2hex(UConverter::transcode('€', 'windows-1252', 'UTF-8')), "\n";
var_dump(intl_get_error_code(), intl_get_error_message());

foreach (['ibm-37,swaplfnl', 'ibm-37-s390', 'ibm-37,swaplfnl=0',
    'ibm-37,SWAPLFNL', 'ibm-273_P100-1995,swaplfnl', 'CP437,swaplfnl'] as $name) {
    $converter = new UConverter('UTF-8', $name);
    $copy = clone $converter;
    echo $copy->getSourceEncoding(), ' ', bin2hex($copy->convert("\x25\x15")), ' ',
        bin2hex($copy->convert("\n\u{85}", true)), "\n";
}
"#,
        r#"ibm-5348_P100-1997 0 cc916e51644a12e8de4ad160910c171a58621ee5dc3a6da6f8b00f8684085f33 40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
e93f
ibm-912_P100-1995 0 a5871b0f978b840b9fad23483563caf9edf42c1828bff529f7594779ebaf5210 40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
e93f
ibm-437_P100-1995 0 fccf0cfe8176b21a5d88bd1284b3f5c6abe3d5e7cc622f76fed0673739516c10 40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
823f
ibm-37_P100-1995 0 5324efcff066d6ba174bc227a54630f79aba8afd2a473959f92bbfc140ffdb57 40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
513f
gsm-03.38-2009 0 ebb4b4bbf266862ae957d6c3d67aa124e2104a889e647f8d7029e638aa41069d 052456b84f66d4d7cf231e4f9dfebbc332bee48473b1775c8b9ac1332a1cd195
053f
80
int(-122)
string(106) "UConverter::transcode(): Ambiguous encoding specified, using ibm-5348_P100-1997: U_AMBIGUOUS_ALIAS_WARNING"
ibm-37_P100-1995,swaplfnl c2850a 1525
ibm-37_P100-1995,swaplfnl c2850a 1525
ibm-37_P100-1995,swaplfnl c2850a 1525
ibm-37_P100-1995 0ac285 2515
ibm-273_P100-1995,swaplfnl c2850a 1525
ibm-437_P100-1995 2515 0a7f
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn converter_metadata() {
    super::assert_php(
        r#"<?php
// requires: intl
echo hash('sha256', serialize(UConverter::getAvailable())), "\n";
var_dump(UConverter::getStandards());
foreach (['utf-0008', 'u t.f+8', 'latin-0001', "UTF-8\0suffix", 'UTF-8,version=1',
    '', 'unknown', str_repeat('-', 55) . 'utf8', str_repeat('-', 56) . 'utf8'] as $name) {
    var_dump(UConverter::getAliases($name), intl_get_error_code(), intl_get_error_message());
}
"#,
        r#"6557f5447ff87397631c382aff242e45b942e63a8147ba4f896e853b4fb0da5d
array(7) {
  [0]=>
  string(5) "UTR22"
  [1]=>
  string(3) "IBM"
  [2]=>
  string(7) "WINDOWS"
  [3]=>
  string(4) "JAVA"
  [4]=>
  string(4) "IANA"
  [5]=>
  string(4) "MIME"
  [6]=>
  string(0) ""
}
array(14) {
  [0]=>
  string(5) "UTF-8"
  [1]=>
  string(8) "ibm-1208"
  [2]=>
  string(8) "ibm-1209"
  [3]=>
  string(8) "ibm-5304"
  [4]=>
  string(8) "ibm-5305"
  [5]=>
  string(9) "ibm-13496"
  [6]=>
  string(9) "ibm-13497"
  [7]=>
  string(9) "ibm-17592"
  [8]=>
  string(9) "ibm-17593"
  [9]=>
  string(13) "windows-65001"
  [10]=>
  string(6) "cp1208"
  [11]=>
  string(8) "x-UTF_8J"
  [12]=>
  string(17) "unicode-1-1-utf-8"
  [13]=>
  string(17) "unicode-2-0-utf-8"
}
int(0)
string(12) "U_ZERO_ERROR"
array(14) {
  [0]=>
  string(5) "UTF-8"
  [1]=>
  string(8) "ibm-1208"
  [2]=>
  string(8) "ibm-1209"
  [3]=>
  string(8) "ibm-5304"
  [4]=>
  string(8) "ibm-5305"
  [5]=>
  string(9) "ibm-13496"
  [6]=>
  string(9) "ibm-13497"
  [7]=>
  string(9) "ibm-17592"
  [8]=>
  string(9) "ibm-17593"
  [9]=>
  string(13) "windows-65001"
  [10]=>
  string(6) "cp1208"
  [11]=>
  string(8) "x-UTF_8J"
  [12]=>
  string(17) "unicode-1-1-utf-8"
  [13]=>
  string(17) "unicode-2-0-utf-8"
}
int(0)
string(12) "U_ZERO_ERROR"
array(11) {
  [0]=>
  string(10) "ISO-8859-1"
  [1]=>
  string(7) "ibm-819"
  [2]=>
  string(6) "IBM819"
  [3]=>
  string(5) "cp819"
  [4]=>
  string(6) "latin1"
  [5]=>
  string(6) "8859_1"
  [6]=>
  string(11) "csISOLatin1"
  [7]=>
  string(10) "iso-ir-100"
  [8]=>
  string(15) "ISO_8859-1:1987"
  [9]=>
  string(2) "l1"
  [10]=>
  string(3) "819"
}
int(0)
string(12) "U_ZERO_ERROR"
array(14) {
  [0]=>
  string(5) "UTF-8"
  [1]=>
  string(8) "ibm-1208"
  [2]=>
  string(8) "ibm-1209"
  [3]=>
  string(8) "ibm-5304"
  [4]=>
  string(8) "ibm-5305"
  [5]=>
  string(9) "ibm-13496"
  [6]=>
  string(9) "ibm-13497"
  [7]=>
  string(9) "ibm-17592"
  [8]=>
  string(9) "ibm-17593"
  [9]=>
  string(13) "windows-65001"
  [10]=>
  string(6) "cp1208"
  [11]=>
  string(8) "x-UTF_8J"
  [12]=>
  string(17) "unicode-1-1-utf-8"
  [13]=>
  string(17) "unicode-2-0-utf-8"
}
int(0)
string(12) "U_ZERO_ERROR"
array(0) {
}
int(0)
string(12) "U_ZERO_ERROR"
array(0) {
}
int(0)
string(12) "U_ZERO_ERROR"
array(0) {
}
int(0)
string(12) "U_ZERO_ERROR"
array(14) {
  [0]=>
  string(5) "UTF-8"
  [1]=>
  string(8) "ibm-1208"
  [2]=>
  string(8) "ibm-1209"
  [3]=>
  string(8) "ibm-5304"
  [4]=>
  string(8) "ibm-5305"
  [5]=>
  string(9) "ibm-13496"
  [6]=>
  string(9) "ibm-13497"
  [7]=>
  string(9) "ibm-17592"
  [8]=>
  string(9) "ibm-17593"
  [9]=>
  string(13) "windows-65001"
  [10]=>
  string(6) "cp1208"
  [11]=>
  string(8) "x-UTF_8J"
  [12]=>
  string(17) "unicode-1-1-utf-8"
  [13]=>
  string(17) "unicode-2-0-utf-8"
}
int(0)
string(12) "U_ZERO_ERROR"
bool(false)
int(15)
string(93) "UConverter::getAliases(): returned error 15: U_BUFFER_OVERFLOW_ERROR: U_BUFFER_OVERFLOW_ERROR"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn converter_native_encodings() {
    super::assert_php(
        r#"<?php
// requires: intl
$input = "A\0\xe1\x80B\xed\xa0\x80\xf0\x90\x80\u{AD}\u{200B}\u{E9}\u{1F600}";
foreach (['UTF-8', 'US-ASCII', 'latin1'] as $source) {
    foreach (['UTF-8', 'ASCII', 'ISO-8859-1', 'UTF-16BE'] as $dest) {
        $converter = new UConverter($dest, $source);
        $copy = clone $converter;
        var_dump($copy->getSourceEncoding(), $copy->getDestinationType(),
            bin2hex($copy->getSubstChars()));
        echo bin2hex($copy->convert($input)), "\n";
        echo bin2hex($copy->convert($input, true)), "\n";
        echo bin2hex(UConverter::transcode($input, $dest, $source, ['to_subst' => '?'])), "\n";
        var_dump($copy->setSubstChars('?'));
        echo bin2hex($copy->convert($input)), "\n";
    }
}
"#,
        r#"string(5) "UTF-8"
int(4)
string(6) "efbfbd"
4100efbfbd42efbfbdefbfbdefbfbdefbfbdc2ade2808bc3a9f09f9880
4100efbfbd42efbfbdefbfbdefbfbdefbfbdc2ade2808bc3a9f09f9880
4100efbfbd42efbfbdefbfbdefbfbdefbfbdc2ade2808bc3a9f09f9880
bool(true)
4100efbfbd42efbfbdefbfbdefbfbdefbfbdc2ade2808bc3a9f09f9880
string(5) "UTF-8"
int(26)
string(6) "efbfbd"
41001a421a1a1a1a1a1a
4100efbfbdefbfbd42efbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbd
41003f423f3f3f3f3f3f
bool(true)
41003f423f3f3f3f3f3f
string(5) "UTF-8"
int(3)
string(6) "efbfbd"
41001a421a1a1a1aade91a
4100c3a1c28042c3adc2a0c280c3b0c290c280c382c2adc3a2c280c28bc383c2a9c3b0c29fc298c280
41003f423f3f3f3fade93f
bool(true)
41003f423f3f3f3fade93f
string(5) "UTF-8"
int(5)
string(6) "efbfbd"
00410000fffd0042fffdfffdfffdfffd00ad200b00e9d83dde00
e48480ee8680e48badea8280ef8290e88382eab7a2e8828bec8ea9ef829fe9a280

bool(false)
00410000fffd0042fffdfffdfffdfffd00ad200b00e9d83dde00
string(8) "US-ASCII"
int(4)
string(2) "1a"
4100efbfbdefbfbd42efbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbd
41001a421a1a1a1a1a1a
4100efbfbdefbfbd42efbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbd
bool(true)
4100efbfbdefbfbd42efbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbdefbfbd
string(8) "US-ASCII"
int(26)
string(2) "1a"
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
bool(true)
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
string(8) "US-ASCII"
int(3)
string(2) "1a"
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
bool(true)
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
string(8) "US-ASCII"
int(5)
string(2) "1a"
00410000fffdfffd0042fffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffd
1a1a1a1a1a1a1a1a1a1a1a

bool(false)
00410000fffdfffd0042fffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffdfffd
string(10) "ISO-8859-1"
int(4)
string(2) "1a"
4100c3a1c28042c3adc2a0c280c3b0c290c280c382c2adc3a2c280c28bc383c2a9c3b0c29fc298c280
41001a421a1a1a1aade91a
4100c3a1c28042c3adc2a0c280c3b0c290c280c382c2adc3a2c280c28bc383c2a9c3b0c29fc298c280
bool(true)
4100c3a1c28042c3adc2a0c280c3b0c290c280c382c2adc3a2c280c28bc383c2a9c3b0c29fc298c280
string(10) "ISO-8859-1"
int(26)
string(2) "1a"
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41001a1a421a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
bool(true)
41003f3f423f3f3f3f3f3f3f3f3f3f3f3f3f3f3f3f
string(10) "ISO-8859-1"
int(3)
string(2) "1a"
4100e18042eda080f09080c2ade2808bc3a9f09f9880
4100e18042eda080f09080c2ade2808bc3a9f09f9880
4100e18042eda080f09080c2ade2808bc3a9f09f9880
bool(true)
4100e18042eda080f09080c2ade2808bc3a9f09f9880
string(10) "ISO-8859-1"
int(5)
string(2) "1a"
0041000000e10080004200ed00a0008000f00090008000c200ad00e20080008b00c300a900f0009f00980080
1a1a1a1a1a1a1a1a1a1a1a

bool(false)
0041000000e10080004200ed00a0008000f00090008000c200ad00e20080008b00c300a900f0009f00980080
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn converter_unicode_byte_order() {
    super::assert_php(
        r#"<?php
// requires: intl
foreach (['UTF-16', 'UTF-16BE', 'UTF-16LE', 'UTF-32', 'UTF-32BE', 'UTF-32LE'] as $encoding) {
    $converter = new UConverter($encoding, 'UTF-8');
    echo $converter->getDestinationEncoding(), ' ', $converter->getDestinationType(), "\n";
    foreach (['', "\u{FEFF}A\u{1F600}", "\xED\xA0\x80"] as $text) {
        echo bin2hex($converter->convert($text)), "\n";
    }
    foreach (['feff0041', 'fffe4100', 'd80000', 'd8000041', '0000feff00000041',
        'fffe000041000000', '0000d800', '00110000', '000000'] as $hex) {
        echo bin2hex($converter->convert(hex2bin($hex), true)), "\n";
    }
}

// CESU-8 decoding can produce an isolated UTF-16 surrogate. Encoding it
// uses the destination's substitution bytes.
foreach (['UTF-8' => '?', 'UTF-16' => '??', 'UTF-32' => '????', 'US-ASCII' => '?'] as $encoding => $substitution) {
    foreach (["\xED\xA0\x80", "\xED\xB0\x80", "\xED\xA0\xBD\xED\xB8\x80"] as $cesu8) {
        echo bin2hex(UConverter::transcode($cesu8, $encoding, 'CESU-8', [
            'to_subst' => $substitution,
        ])), "\n";
    }
}

foreach (['UTF-16,version=1', 'UTF-16,version=2', 'UnicodeBig', 'UnicodeLittle'] as $encoding) {
    $converter = new UConverter($encoding, $encoding);
    echo $converter->getSourceEncoding(), ' ', bin2hex($converter->getSubstChars()), "\n";
    echo bin2hex(UConverter::transcode("A\u{1F600}", $encoding, 'UTF-8')), "\n";
    foreach (['', '41', '00410042', 'feff0041', 'fffe4100', 'feffd80000'] as $hex) {
        echo bin2hex(UConverter::transcode(hex2bin($hex), 'UTF-8', $encoding)), "\n";
    }
}

$cesu = new UConverter('CESU-8', 'UTF-8');
echo bin2hex($cesu->convert("\u{1F600}")), "\n";
foreach (['eda080', 'edb080', 'eda0', 'eda080edb080', 'f09f9880', 'f09080', 'c080'] as $hex) {
    $input = hex2bin($hex);
    echo bin2hex($cesu->convert($input, true)), ' ',
        bin2hex(UConverter::transcode($input, 'CESU-8', 'CESU-8')), "\n";
}

foreach (['UTF16_PlatformEndian', 'UTF16_OppositeEndian', 'UTF32_PlatformEndian', 'UTF32_OppositeEndian'] as $alias) {
    foreach (['', ',version=1', ',locale=x,swaplfnl'] as $options) {
        $converter = new UConverter($alias . $options, 'UTF-8');
        echo $converter->getDestinationEncoding(), ' ', $converter->getDestinationType(), ' ',
            bin2hex($converter->convert("A\u{1F600}")), "\n";
    }
}
"#,
        r#"UTF-16 29

fffefffe41003dd800de
fffefdfffdfffdff
41
41
efbfbd
efbfbd41
00efbbbf0041
004100
00efbfbd
1100
00efbfbd
UTF-16BE 5

feff0041d83dde00
fffdfffdfffd
efbbbf41
efbfbee48480
efbfbd
efbfbd41
00efbbbf0041
efbfbe00e4848000
00efbfbd
1100
00efbfbd
UTF-16LE 6

fffe41003dd800de
fdfffdfffdff
efbfbee48480
efbbbf41
c398efbfbd
c398e48480
00efbfbe00e48480
efbbbf004100
00c398
e1848000
00efbfbd
UTF-32 30

fffe0000fffe00004100000000f60100
fffe0000fdff0000fdff0000fdff0000
efbfbd
efbfbd
efbfbd
efbfbd
41
41
efbfbd
efbfbd
efbfbd
UTF-32BE 7

0000feff000000410001f600
0000fffd0000fffd0000fffd
efbfbd
efbfbd
efbfbd
efbfbd
efbbbf41
efbfbdefbfbd
efbfbd
efbfbd
efbfbd
UTF-32LE 8

fffe00004100000000f60100
fdff0000fdff0000fdff0000
efbfbd
efbfbd
efbfbd
efbfbd
efbfbdefbfbd
efbbbf41
efbfbd
e18480
efbfbd
3f
3f
f09f9880
fffe3f3f
fffe3f3f
fffe3dd800de
fffe00003f3f3f3f
fffe00003f3f3f3f
fffe000000f60100
3f
3f
3f
UTF-16,version=1 fdff
fffe41003dd800de

efbfbd
efbfbd42
41
41
efbfbd
UTF-16,version=2 fffd
feff0041d83dde00

efbfbd
4142
41
41
efbfbd
UTF-16BE,version=1 fffd
feff0041d83dde00

efbfbd
4142
41
efbfbde48480
efbfbd
UTF-16LE,version=1 fdff
fffe41003dd800de

efbfbd
e48480e48880
efbfbde48480
41
efbfbdc398efbfbd
eda0bdedb880
efbfbd eda080
efbfbd edb080
efbfbd efbfbd
f0908080 eda080edb080
efbfbd efbfbd
efbfbd efbfbd
efbfbdefbfbd efbfbdefbfbd
UTF-16LE 6 41003dd800de
UTF-16LE,version=1 6 fffe41003dd800de
UTF-16LE 6 41003dd800de
UTF-16BE 5 0041d83dde00
UTF-16BE,version=1 5 feff0041d83dde00
UTF-16BE 5 0041d83dde00
UTF-32LE 8 4100000000f60100
UTF-32LE 8 4100000000f60100
UTF-32LE 8 4100000000f60100
UTF-32BE 7 000000410001f600
UTF-32BE 7 000000410001f600
UTF-32BE 7 000000410001f600
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn dateformat_failed_parse_offsets() {
    super::assert_php(
        r#"<?php
$formatter = new IntlDateFormatter('en_US', IntlDateFormatter::NONE, IntlDateFormatter::NONE, 'UTC', IntlDateFormatter::GREGORIAN, 'yyyy-MM-dd');
foreach (['parse', 'localtime', 'parseToCalendar'] as $method) {
    foreach ([4, 1, -1, -2, 99] as $offset) {
        var_dump($formatter->$method("😀2017-xx-12", $offset), $offset, intl_get_error_code());
    }
}
"#,
        r#"bool(false)
int(9)
int(9)
bool(false)
int(1)
int(10)
bool(false)
int(-1)
int(0)
bool(false)
int(-2)
int(0)
bool(false)
int(99)
int(0)
bool(false)
int(9)
int(9)
bool(false)
int(1)
int(10)
bool(false)
int(-1)
int(0)
bool(false)
int(-2)
int(0)
bool(false)
int(99)
int(0)
bool(false)
int(9)
int(9)
bool(false)
int(1)
int(10)
bool(false)
int(0)
int(9)
bool(false)
int(-2)
int(0)
bool(false)
int(99)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn error_names() {
    super::assert_php(
        r#"<?php
foreach ([-129, -128, -1, 0, 1, 31, 32, 0x10000, 0x10100, 0x10200, 0x10300, 0x10400,
          0x10500, 0x105ff, 0x100000001, PHP_INT_MIN, PHP_INT_MAX] as $code) {
    var_dump(intl_error_name($code), intl_is_failure($code));
}
"#,
        r#"string(18) "[BOGUS UErrorCode]"
bool(false)
string(24) "U_USING_FALLBACK_WARNING"
bool(false)
string(18) "[BOGUS UErrorCode]"
bool(false)
string(12) "U_ZERO_ERROR"
bool(false)
string(24) "U_ILLEGAL_ARGUMENT_ERROR"
bool(true)
string(22) "U_INPUT_TOO_LONG_ERROR"
bool(true)
string(18) "[BOGUS UErrorCode]"
bool(true)
string(25) "U_BAD_VARIABLE_DEFINITION"
bool(true)
string(18) "U_UNEXPECTED_TOKEN"
bool(true)
string(20) "U_BRK_INTERNAL_ERROR"
bool(true)
string(22) "U_REGEX_INTERNAL_ERROR"
bool(true)
string(29) "U_STRINGPREP_PROHIBITED_ERROR"
bool(true)
string(17) "U_PLUGIN_TOO_HIGH"
bool(true)
string(18) "[BOGUS UErrorCode]"
bool(true)
string(24) "U_ILLEGAL_ARGUMENT_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
bool(false)
string(18) "[BOGUS UErrorCode]"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn grapheme_boundaries() {
    super::assert_php(
        r#"<?php
foreach (["👩‍👩‍👧‍👦a", "🇺🇸🇨🇦x", "e\u{0301}न\u{094D}द", "x\r\ny",
          "a\xE2\x82b", "\xFFa"] as $text) {
    var_dump(grapheme_strlen($text), intl_get_error_message());
    var_dump(grapheme_substr($text, -2, 1), intl_get_error_message());
    var_dump(array_map('bin2hex', grapheme_str_split($text, 2)));
    foreach ([GRAPHEME_EXTR_COUNT, GRAPHEME_EXTR_MAXBYTES, GRAPHEME_EXTR_MAXCHARS] as $type) {
        $next = 0;
        $part = grapheme_extract($text, 3, $type, 0, $next);
        var_dump($part === false ? false : bin2hex($part), $next);
    }
}
var_dump(grapheme_levenshtein("e\u{0301}👩‍👧", "é👩‍👧", locale: "en"));

// The PHP reference joins leading viramas to the following consonant.
$text = "\u{094D}\u{0915}";
var_dump(grapheme_strlen($text), array_map('bin2hex', grapheme_str_split($text)));
$next = 0;
var_dump(bin2hex(grapheme_extract("क\u{094D}त", 2, GRAPHEME_EXTR_MAXBYTES, 3, $next)), $next);
"#,
        b"int(2)\nstring(12) \"U_ZERO_ERROR\"\nstring(25) \"\xf0\x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x91\xa7\xe2\x80\x8d\xf0\x9f\x91\xa6\"\nstring(12) \"U_ZERO_ERROR\"\narray(1) {\n  [0]=>\n  string(52) \"f09f91a9e2808df09f91a9e2808df09f91a7e2808df09f91a661\"\n}\nstring(52) \"f09f91a9e2808df09f91a9e2808df09f91a7e2808df09f91a661\"\nint(26)\nstring(0) \"\"\nint(0)\nstring(0) \"\"\nint(0)\nint(3)\nstring(12) \"U_ZERO_ERROR\"\nstring(8) \"\xf0\x9f\x87\xa8\xf0\x9f\x87\xa6\"\nstring(12) \"U_ZERO_ERROR\"\narray(2) {\n  [0]=>\n  string(32) \"f09f87baf09f87b8f09f87a8f09f87a6\"\n  [1]=>\n  string(2) \"78\"\n}\nstring(34) \"f09f87baf09f87b8f09f87a8f09f87a678\"\nint(17)\nstring(0) \"\"\nint(0)\nstring(16) \"f09f87baf09f87b8\"\nint(8)\nint(2)\nstring(12) \"U_ZERO_ERROR\"\nstring(3) \"e\xcc\x81\"\nstring(12) \"U_ZERO_ERROR\"\narray(1) {\n  [0]=>\n  string(24) \"65cc81e0a4a8e0a58de0a4a6\"\n}\nstring(24) \"65cc81e0a4a8e0a58de0a4a6\"\nint(12)\nstring(6) \"65cc81\"\nint(3)\nstring(6) \"65cc81\"\nint(3)\nint(3)\nstring(12) \"U_ZERO_ERROR\"\nstring(2) \"\r\n\"\nstring(12) \"U_ZERO_ERROR\"\narray(2) {\n  [0]=>\n  string(6) \"780d0a\"\n  [1]=>\n  string(2) \"79\"\n}\nstring(8) \"780d0a79\"\nint(4)\nstring(6) \"780d0a\"\nint(3)\nstring(6) \"780d0a\"\nint(3)\nNULL\nstring(80) \"grapheme_strlen(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND\"\nbool(false)\nstring(80) \"grapheme_substr(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND\"\narray(2) {\n  [0]=>\n  string(6) \"61e282\"\n  [1]=>\n  string(2) \"62\"\n}\nstring(8) \"61e28262\"\nint(4)\nstring(6) \"61e282\"\nint(3)\nstring(8) \"61e28262\"\nint(4)\nNULL\nstring(80) \"grapheme_strlen(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND\"\nbool(false)\nstring(80) \"grapheme_substr(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND\"\narray(1) {\n  [0]=>\n  string(4) \"ff61\"\n}\nstring(2) \"61\"\nint(2)\nstring(2) \"61\"\nint(2)\nstring(2) \"61\"\nint(2)\nint(0)\nint(1)\narray(1) {\n  [0]=>\n  string(12) \"e0a58de0a495\"\n}\nstring(0) \"\"\nint(3)\n",
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn grapheme_collation() {
    super::assert_php(
        r#"<?php
foreach ([
    ["é", "e\u{0301}", "en"],
    ["❤", "❤️", "ja_JP-u-ks-identic"],
    ["I", "ı", "tr-u-ks-level1"],
    ["e", "é", "en@colStrength=primary"],
    ["e", "é", "en-u-ks-level2"],
    ["E", "e", "en-u-kc-true-ks-level1"],
    ["a\u{034F}", "a", "en"],
    ["aab", "Ab", "en-u-ks-level1"],
    ["2", "٢", "en-u-kn"],
    ["ä", "a", "de-u-co-search-ks-level1"],
    ["a", "b", "en-u-ks-level1-foo"],
    ["a", "b", "en-u-kr-foo"],
    ["a", "b", "en@colhiraganaquaternary=yes"],
    ["a", "b", "en-u-ks-foo"],
    ["a", "b", "en@colstrength=!!"],
] as [$first, $second, $locale]) {
    var_dump(grapheme_levenshtein($first, $second, 2, 3, 4, $locale));
    var_dump(intl_get_error_code());
}
"#,
        r#"int(0)
int(0)
int(3)
int(0)
int(0)
int(0)
int(0)
int(0)
int(3)
int(0)
int(3)
int(0)
int(0)
int(0)
int(4)
int(0)
int(0)
int(0)
int(3)
int(0)
bool(false)
int(1)
bool(false)
int(1)
bool(false)
int(16)
bool(false)
int(1)
bool(false)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn grapheme_search_offsets() {
    super::assert_php(
        r#"<?php
foreach ([
    ["éaéaé", "é", "en"],
    ["x\u{094D}क क", "क", "en"],
    ["👩‍👧👩a👩‍👧", "\0", "en"],
    ["cHchh", "ch", "cs"],
    ["éa", "", "en"],
] as [$text, $needle, $locale]) {
    foreach ([-2, -1, 0, 1, 2] as $offset) {
        var_dump(grapheme_strpos($text, $needle, $offset, $locale));
        var_dump(grapheme_strrpos($text, $needle, $offset, $locale));
    }
    var_dump(grapheme_strstr($text, $needle, false, $locale));
    var_dump(grapheme_stristr($text, $needle, true, $locale));
}
"#,
        r#"int(4)
int(2)
int(4)
int(4)
int(0)
int(4)
int(2)
int(4)
int(2)
int(4)
string(8) "éaéaé"
string(0) ""
int(2)
bool(false)
int(2)
int(2)
int(2)
int(2)
int(2)
int(2)
int(2)
int(2)
string(3) "क"
string(8) "x्क "
int(2)
int(2)
int(3)
int(3)
int(0)
bool(false)
int(1)
bool(false)
int(2)
bool(false)
string(27) "👩‍👧👩a👩‍👧"
string(0) ""
int(2)
int(2)
bool(false)
int(2)
int(2)
int(2)
int(2)
int(2)
int(2)
int(2)
string(3) "chh"
string(0) ""
int(0)
int(0)
int(1)
int(1)
int(0)
int(2)
int(1)
int(2)
int(2)
int(2)
string(3) "éa"
string(0) ""
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn idna_ascii() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['Example.COM.', 'a..B', '-X-', 'ab--xy', "X\0Y", str_repeat('A', 64),
    str_repeat('A', 254), str_repeat('A', 255), str_repeat('A', 1008)] as $name) {
    foreach (['idn_to_ascii', 'idn_to_utf8'] as $convert) {
        foreach ([IDNA_DEFAULT, IDNA_USE_STD3_RULES] as $options) {
            $result = $convert($name, $options, INTL_IDNA_VARIANT_UTS46, $info);
            echo json_encode([$result, $info, intl_get_error_code()]), "\n";
        }
    }
}
"#,
        r#"["example.com.",{"result":"example.com.","isTransitionalDifferent":false,"errors":0},0]
["example.com.",{"result":"example.com.","isTransitionalDifferent":false,"errors":0},0]
["example.com.",{"result":"example.com.","isTransitionalDifferent":false,"errors":0},0]
["example.com.",{"result":"example.com.","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"a..b","isTransitionalDifferent":false,"errors":1},0]
[false,{"result":"a..b","isTransitionalDifferent":false,"errors":1},0]
[false,{"result":"a..b","isTransitionalDifferent":false,"errors":1},0]
[false,{"result":"a..b","isTransitionalDifferent":false,"errors":1},0]
[false,{"result":"-x-","isTransitionalDifferent":false,"errors":24},0]
[false,{"result":"-x-","isTransitionalDifferent":false,"errors":24},0]
[false,{"result":"-x-","isTransitionalDifferent":false,"errors":24},0]
[false,{"result":"-x-","isTransitionalDifferent":false,"errors":24},0]
[false,{"result":"ab--xy","isTransitionalDifferent":false,"errors":32},0]
[false,{"result":"ab--xy","isTransitionalDifferent":false,"errors":32},0]
[false,{"result":"ab--xy","isTransitionalDifferent":false,"errors":32},0]
[false,{"result":"ab--xy","isTransitionalDifferent":false,"errors":32},0]
["x\u0000y",{"result":"x\u0000y","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"x\ufffdy","isTransitionalDifferent":false,"errors":128},0]
["x\u0000y",{"result":"x\u0000y","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"x\ufffdy","isTransitionalDifferent":false,"errors":128},0]
[false,{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":2},0]
[false,{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":2},0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
[false,{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":6},0]
[false,{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":6},0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
[false,[],0]
[false,[],0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",{"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isTransitionalDifferent":false,"errors":0},0]
[false,[],0]
[false,[],0]
[false,[],0]
[false,[],0]
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn normalizer_forms() {
    super::assert_php(
        r#"<?php
foreach ([
    "Ǻ", "é", "한", "ﬃ", "A\u{00AD}\u{030A}", "\u{FE0F}",
    "\u{FDFA}", "\u{1CCF0}", "\xFF", "\xE2\x82", "a\xFF",
] as $input) {
    foreach ([Normalizer::FORM_D, Normalizer::FORM_KD, Normalizer::FORM_C,
              Normalizer::FORM_KC, Normalizer::FORM_KC_CF] as $form) {
        var_dump(Normalizer::normalize($input, $form), intl_get_error_message());
        var_dump(Normalizer::isNormalized($input, $form), intl_get_error_message());
        var_dump(Normalizer::getRawDecomposition($input, $form), intl_get_error_message());
    }
}
"#,
        concat!(
r#"string(5) "Ǻ"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(4) "Ǻ"
string(12) "U_ZERO_ERROR"
string(5) "Ǻ"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(4) "Ǻ"
string(12) "U_ZERO_ERROR"
string(2) "Ǻ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(4) "Ǻ"
string(12) "U_ZERO_ERROR"
string(2) "Ǻ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(4) "Ǻ"
string(12) "U_ZERO_ERROR"
string(2) "ǻ"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(2) "ǻ"
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
string(2) "é"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
string(2) "é"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
string(2) "é"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(3) "é"
string(12) "U_ZERO_ERROR"
string(9) "한"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(6) "한"
string(12) "U_ZERO_ERROR"
string(9) "한"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(6) "한"
string(12) "U_ZERO_ERROR"
string(3) "한"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(6) "한"
string(12) "U_ZERO_ERROR"
string(3) "한"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(6) "한"
string(12) "U_ZERO_ERROR"
string(3) "한"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
string(6) "한"
string(12) "U_ZERO_ERROR"
string(3) "ﬃ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
string(3) "ﬃ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(3) "ffi"
string(12) "U_ZERO_ERROR"
string(5) "A"#, "\u{ad}", r#"̊"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
string(5) "A"#, "\u{ad}", r#"̊"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
string(5) "A"#, "\u{ad}", r#"̊"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
string(5) "A"#, "\u{ad}", r#"̊"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
string(2) "å"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
string(3) "️"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(3) "️"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(3) "️"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(3) "️"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(0) ""
string(12) "U_ZERO_ERROR"
string(3) "ﷺ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
string(3) "ﷺ"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(33) "صلى الله عليه وسلم"
string(12) "U_ZERO_ERROR"
string(4) "𜳰"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
string(4) "𜳰"
string(12) "U_ZERO_ERROR"
bool(true)
string(12) "U_ZERO_ERROR"
NULL
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
bool(false)
string(12) "U_ZERO_ERROR"
string(1) "0"
string(12) "U_ZERO_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(84) "Normalizer::getRawDecomposition(): Code point out of range: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
bool(false)
string(86) "Normalizer::normalize(): Error converting input string to UTF-16: U_INVALID_CHAR_FOUND"
bool(false)
string(84) "Normalizer::isNormalized(): Error converting string to UTF-16.: U_INVALID_CHAR_FOUND"
NULL
string(124) "Normalizer::getRawDecomposition(): Input string must be exactly one UTF-8 encoded code point long.: U_ILLEGAL_ARGUMENT_ERROR"
"#
).as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_case() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['upper', 'Any-LoWeR', 'NFD;Lower', 'Upper;Lower', 'Hex-Any;Lower'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $t = Transliterator::create($id, $direction);
        var_dump($t->id, (clone $t)->createInverse()->id);
        var_dump($t->transliterate("Straße ﬃ İ ὈΣ𐐀"));
        var_dump($t->transliterate("AΣB", 0, 2));
        var_dump($t->transliterate("AΣB", 1, 2));
        var_dump($t->transliterate("AΣ’B"));
    }
}
foreach (['Lower', 'Upper', 'Upper;Lower', 'Upper;Remove'] as $id) {
    $t = Transliterator::create($id);
    foreach (['𐐀x', '𐐀'] as $input) {
        foreach ([[0, 1], [1, 2]] as [$start, $end]) {
            var_dump($t->transliterate($input, $start, $end), $t->getErrorCode());
        }
    }
}

foreach (['tr-Lower', 'TR-Upper', 'az-Lower', 'az-Upper', 'lt-Lower', 'lt-Upper', 'lt-Upper;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code(), intl_get_error_message());
    var_dump(Transliterator::create($id, Transliterator::REVERSE), intl_get_error_code());
    foreach (["I\u{323}\u{307}", "i\u{307}\u{307}", "Į\u{301}", "Ì J\u{301}", "😀Ii", "𐐀I"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['EL-upper', 'el-Lower', 'NFC;el-Lower', 'el-Upper;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (["ἄ ᾇ ΐ ῗ", "α\u{30B}\u{301}", "α\u{345}\u{345}", "AΣ\u{345}B", "😀ᾇ"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['Title', 'Any-tiTLe', 'NFD;Title', 'Title;Remove'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["ß ǳ ﬃ 123abc", "aΣ ’a", "ÉCOLE can't", "𐐨xyz", "\u{0345}A", " ’AbC"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
// Looking backward from sigma can decode the pair at the split start.
var_dump(transliterator_transliterate('Title', '🄰ⁱΣ', 1, 4));

foreach (['nl-Title', 'NL-tiTLE;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (['ijssel ij', 'a’ij', 'a-Ĳ', '😀ij', 'ijij'] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}

foreach (['tr-Title', 'AZ-title', 'lt-Title', 'el-Title;NFC'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse(), intl_get_error_code());
    foreach (["istanbul aİ aI\u{307}", "aJ\u{301}", "aI\u{328}\u{301}", "AΣ\u{345}B", "𐐨ı"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
"#,
        r#"string(5) "upper"
string(5) "Lower"
string(24) "STRASSE FFI İ ὈΣ𐐀"
string(4) "AΣB"
string(4) "AΣB"
string(7) "AΣ’B"
string(5) "Lower"
string(5) "Upper"
string(25) "straße ﬃ i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(9) "Any-LoWeR"
string(9) "Any-Upper"
string(25) "straße ﬃ i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(9) "Any-Upper"
string(9) "Any-Lower"
string(24) "STRASSE FFI İ ὈΣ𐐀"
string(4) "AΣB"
string(4) "AΣB"
string(7) "AΣ’B"
string(9) "NFD;Lower"
string(9) "Upper;NFC"
string(26) "straße ﬃ i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(9) "Upper;NFC"
string(9) "NFD;Lower"
string(24) "STRASSE FFI İ ὈΣ𐐀"
string(4) "AΣB"
string(4) "AΣB"
string(7) "AΣ’B"
string(11) "Upper;Lower"
string(11) "Upper;Lower"
string(25) "strasse ffi i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(11) "Upper;Lower"
string(11) "Upper;Lower"
string(25) "strasse ffi i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(13) "Hex-Any;Lower"
string(13) "Upper;Any-Hex"
string(25) "straße ﬃ i̇ ὀσ𐐨"
string(4) "aςB"
string(4) "AσB"
string(7) "aσ’b"
string(13) "Upper;Any-Hex"
string(13) "Hex-Any;Lower"
string(108) "\u0053\u0054\u0052\u0041\u0053\u0053\u0045\u0020\u0046\u0046\u0049\u0020\u0130\u0020\u1F48\u03A3\uD801\uDC00"
string(13) "\u0041\u03A3B"
string(8) "A\u03A3B"
string(24) "\u0041\u03A3\u2019\u0042"
string(5) "𐐨x"
int(0)
bool(false)
int(10)
string(4) "𐐨"
int(0)
bool(false)
int(10)
string(5) "𐐀x"
int(0)
string(5) "𐐀x"
int(0)
string(4) "𐐀"
int(0)
string(4) "𐐀"
int(0)
string(5) "𐐨x"
int(0)
bool(false)
int(10)
string(4) "𐐨"
int(0)
bool(false)
int(10)
bool(false)
int(10)
bool(false)
int(10)
bool(false)
int(10)
bool(false)
int(10)
string(8) "tr-Lower"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(3) "ị"
string(5) "Ị̇"
string(5) "i̇̇"
string(5) "i̇̇"
string(4) "į́"
string(4) "Į́"
string(6) "ì j́"
string(6) "Ì j́"
string(7) "😀ıi"
string(6) "😀Ii"
string(6) "𐐨ı"
bool(false)
string(8) "TR-Upper"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(5) "Ị̇"
string(5) "Ị̇"
string(6) "İ̇̇"
string(5) "i̇̇"
string(4) "Į́"
string(4) "Į́"
string(6) "Ì J́"
string(6) "Ì J́"
string(7) "😀Iİ"
string(7) "😀Iİ"
string(5) "𐐀I"
string(5) "𐐀I"
string(8) "az-Lower"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(3) "ị"
string(5) "Ị̇"
string(5) "i̇̇"
string(5) "i̇̇"
string(4) "į́"
string(4) "Į́"
string(6) "ì j́"
string(6) "Ì j́"
string(7) "😀ıi"
string(6) "😀Ii"
string(6) "𐐨ı"
bool(false)
string(8) "az-Upper"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(5) "Ị̇"
string(5) "Ị̇"
string(6) "İ̇̇"
string(5) "i̇̇"
string(4) "Į́"
string(4) "Į́"
string(6) "Ì J́"
string(6) "Ì J́"
string(7) "😀Iİ"
string(7) "😀Iİ"
string(5) "𐐀I"
string(5) "𐐀I"
string(8) "lt-Lower"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(7) "ị̇̇"
string(5) "Ị̇"
string(5) "i̇̇"
string(5) "i̇̇"
string(6) "į̇́"
string(4) "Į́"
string(11) "i̇̀ j̇́"
string(8) "Ì j̇́"
string(6) "😀ii"
string(6) "😀Ii"
string(5) "𐐨i"
bool(false)
string(8) "lt-Upper"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(5) "Ị̇"
string(5) "Ị̇"
string(1) "I"
string(5) "i̇̇"
string(4) "Į́"
string(4) "Į́"
string(6) "Ì J́"
string(6) "Ì J́"
string(6) "😀II"
string(6) "😀II"
string(5) "𐐀I"
string(5) "𐐀I"
string(12) "lt-Upper;NFD"
NULL
int(65569)
string(90) "Transliterator::createInverse(): could not create inverse ICU transliterator: U_INVALID_ID"
NULL
int(65569)
string(5) "Ị̇"
string(5) "Ị̇"
string(1) "I"
string(5) "i̇̇"
string(5) "Į́"
string(4) "Į́"
string(7) "Ì J́"
string(6) "Ì J́"
string(6) "😀II"
string(6) "😀II"
string(5) "𐐀I"
string(5) "𐐀I"
string(8) "EL-upper"
NULL
int(65569)
string(11) "Α Α Ι Ι"
string(12) "ἄ Α Ι Ι"
string(6) "Α̋́"
string(6) "α̋́"
string(2) "Α"
string(6) "αΙΙ"
string(4) "AΣB"
string(4) "AΣB"
string(6) "😀Α"
string(7) "😀ᾇ"
string(8) "el-Lower"
NULL
int(65569)
string(14) "ἄ ᾇ ΐ ῗ"
string(14) "ἄ ᾇ ΐ ῗ"
string(6) "α̋́"
string(6) "α̋́"
string(5) "ᾳͅ"
string(6) "ᾳͅ"
string(6) "aσͅb"
string(6) "Aσͅb"
string(7) "😀ᾇ"
string(7) "😀ᾇ"
string(12) "NFC;el-Lower"
NULL
int(65569)
string(14) "ἄ ᾇ ΐ ῗ"
string(14) "ἄ ᾇ ΐ ῗ"
string(6) "α̋́"
string(6) "α̋́"
string(5) "ᾳͅ"
string(6) "ᾳͅ"
string(6) "aσͅb"
string(6) "Aσͅb"
string(7) "😀ᾇ"
string(7) "😀ᾇ"
string(12) "el-Upper;NFD"
NULL
int(65569)
string(11) "Α Α Ι Ι"
string(12) "ἄ Α Ι Ι"
string(6) "Α̋́"
string(6) "α̋́"
string(2) "Α"
string(6) "αΙΙ"
string(4) "AΣB"
string(4) "AΣB"
string(6) "😀Α"
string(7) "😀ᾇ"
string(5) "Title"
string(5) "Lower"
string(16) "Ss ǲ Ffi 123Abc"
string(16) "ß ǲ Ffi 123Abc"
string(8) "Aς ’a"
string(8) "aΣ ’a"
string(12) "École Can't"
string(12) "ÉCole Can't"
string(7) "𐐀xyz"
bool(false)
string(3) "Ιa"
string(3) "ͅA"
string(7) " ’abc"
string(7) " ’abc"
string(9) "Any-tiTLe"
string(9) "Any-Lower"
string(16) "Ss ǲ Ffi 123Abc"
string(16) "ß ǲ Ffi 123Abc"
string(8) "Aς ’a"
string(8) "aΣ ’a"
string(12) "École Can't"
string(12) "ÉCole Can't"
string(7) "𐐀xyz"
bool(false)
string(3) "Ιa"
string(3) "ͅA"
string(7) " ’abc"
string(7) " ’abc"
string(9) "NFD;Title"
string(9) "Lower;NFC"
string(16) "Ss ǲ Ffi 123Abc"
string(16) "ß ǲ Ffi 123Abc"
string(8) "Aς ’a"
string(8) "aΣ ’a"
string(13) "École Can't"
string(12) "ÉCole Can't"
string(7) "𐐀xyz"
bool(false)
string(3) "Ιa"
string(3) "ͅA"
string(7) " ’abc"
string(7) " ’abc"
string(12) "Title;Remove"
string(10) "Null;Lower"
string(0) ""
string(2) "ß"
string(0) ""
string(1) "a"
string(0) ""
string(2) "É"
string(0) ""
bool(false)
string(0) ""
string(2) "ͅ"
string(0) ""
string(1) " "
string(9) "🄰ⁱς"
string(8) "nl-Title"
NULL
int(65569)
string(9) "IJssel IJ"
string(9) "iJssel IJ"
string(6) "A’ij"
string(6) "a’ij"
string(4) "A-Ĳ"
string(4) "a-Ĳ"
string(6) "😀IJ"
string(6) "😀iJ"
string(4) "IJij"
string(4) "iJij"
string(12) "NL-tiTLE;NFD"
NULL
int(65569)
string(9) "IJssel IJ"
string(9) "iJssel IJ"
string(6) "A’ij"
string(6) "a’ij"
string(4) "A-Ĳ"
string(4) "a-Ĳ"
string(6) "😀IJ"
string(6) "😀iJ"
string(4) "IJij"
string(4) "iJij"
string(8) "tr-Title"
NULL
int(65569)
string(18) "İstanbul Ai Aı̇"
string(17) "iStanbul Ai Aı̇"
string(4) "Aj́"
string(4) "aJ́"
string(7) "Aı̨́"
string(6) "aĮ́"
string(6) "Aσͅb"
string(6) "AΣͅb"
string(6) "𐐀ı"
string(5) "𐐨I"
string(8) "AZ-title"
NULL
int(65569)
string(18) "İstanbul Ai Aı̇"
string(17) "iStanbul Ai Aı̇"
string(4) "Aj́"
string(4) "aJ́"
string(7) "Aı̨́"
string(6) "aĮ́"
string(6) "Aσͅb"
string(6) "AΣͅb"
string(6) "𐐀ı"
string(5) "𐐨I"
string(8) "lt-Title"
NULL
int(65569)
string(22) "Istanbul Ai̇̇ Ai̇̇"
string(22) "iStanbul Ai̇̇ Ai̇̇"
string(6) "Aj̇́"
string(4) "aJ́"
string(7) "Aį̇́"
string(5) "aĮ́"
string(6) "Aσͅb"
string(6) "AΣͅb"
string(6) "𐐀ı"
string(5) "𐐨I"
string(12) "el-Title;NFC"
NULL
int(65569)
string(18) "Istanbul Ai̇ Ai̇"
string(18) "iStanbul Ai̇ Ai̇"
string(4) "Aj́"
string(4) "aJ́"
string(5) "Aį́"
string(5) "aĮ́"
string(6) "Aσͅb"
string(6) "AΣͅb"
string(6) "𐐀ı"
string(5) "𐐨I"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_hex() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['Hex', 'Any-Hex/Java', 'Any-Hex/C', 'Any-Hex/Unicode', 'Any-Hex/XML',
          'Any-Hex/XML10', 'Any-Hex/Perl'] as $id) {
    $escape = Transliterator::create($id);
    $unescape = (clone $escape)->createInverse();
    $input = "A😀\0";
    $encoded = $escape->transliterate($input);
    var_dump($escape->id, $unescape->id, $encoded, $unescape->transliterate($encoded));
    var_dump($escape->transliterate($input, 1, 2), $escape->getErrorCode());
    var_dump($escape->transliterate($input, 2, 3), $escape->getErrorCode());
}

$unescape = Transliterator::create('Hex-Any');
foreach (['U+１２３Ｆ', '\uD83D\uDE00', '\uD83D', '&#𝟞𝟝;', '&#x41', 'U+110000!U+0041'] as $input) {
    var_dump($unescape->transliterate($input), $unescape->getErrorCode());
}
var_dump(transliterator_transliterate('Hex-Any;NFC', 'U+0065U+0301'));
"#,
        b"string(3) \"Hex\"\nstring(7) \"Hex-Any\"\nstring(24) \"\\u0041\\uD83D\\uDE00\\u0000\"\nstring(11) \"A\xf0\x9f\x98\x80\\u0000\"\nbool(false)\nint(10)\nbool(false)\nint(10)\nstring(12) \"Any-Hex/Java\"\nstring(12) \"Hex-Any/Java\"\nstring(24) \"\\u0041\\uD83D\\uDE00\\u0000\"\nstring(11) \"A\xf0\x9f\x98\x80\\u0000\"\nbool(false)\nint(10)\nbool(false)\nint(10)\nstring(9) \"Any-Hex/C\"\nstring(9) \"Hex-Any/C\"\nstring(22) \"\\u0041\\U0001F600\\u0000\"\nstring(6) \"A\xf0\x9f\x98\x80\0\"\nstring(12) \"A\\U0001F600\0\"\nint(0)\nbool(false)\nint(10)\nstring(15) \"Any-Hex/Unicode\"\nstring(15) \"Hex-Any/Unicode\"\nstring(19) \"U+0041U+1F600U+0000\"\nstring(6) \"A\xf0\x9f\x98\x80\0\"\nstring(9) \"AU+1F600\0\"\nint(0)\nbool(false)\nint(10)\nstring(11) \"Any-Hex/XML\"\nstring(11) \"Hex-Any/XML\"\nstring(20) \"&#x41;&#x1F600;&#x0;\"\nstring(6) \"A\xf0\x9f\x98\x80\0\"\nstring(11) \"A&#x1F600;\0\"\nint(0)\nbool(false)\nint(10)\nstring(13) \"Any-Hex/XML10\"\nstring(13) \"Hex-Any/XML10\"\nstring(18) \"&#65;&#128512;&#0;\"\nstring(6) \"A\xf0\x9f\x98\x80\0\"\nstring(11) \"A&#128512;\0\"\nint(0)\nbool(false)\nint(10)\nstring(12) \"Any-Hex/Perl\"\nstring(12) \"Hex-Any/Perl\"\nstring(20) \"\\x{41}\\x{1F600}\\x{0}\"\nstring(6) \"A\xf0\x9f\x98\x80\0\"\nstring(11) \"A\\x{1F600}\0\"\nint(0)\nbool(false)\nint(10)\nstring(3) \"\xe1\x88\xbf\"\nint(0)\nstring(4) \"\xf0\x9f\x98\x80\"\nint(0)\nbool(false)\nint(10)\nstring(1) \"A\"\nint(0)\nstring(5) \"&#x41\"\nint(0)\nstring(2) \"!A\"\nint(0)\nstring(2) \"\xc3\xa9\"\n",
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_kana() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['Hiragana-Katakana', 'Katakana - Hiragana', 'Halfwidth-Fullwidth;Katakana-Hiragana'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["Ａa\u{301}①ｶﾞ ゛゜ ヷヸヹヺ", 'カーー ヷー カ😀ー', 'ゕゖ ゟヿ', '😀ｶﾞあー'] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
    var_dump($t->transliterate('カーー', 1, 3));
}
"#,
        r#"string(17) "Hiragana-Katakana"
string(17) "Katakana-Hiragana"
string(31) "Ａá①ガ ゛゜ ヷヸヹヺ"
string(31) "Ａá①ガ ゛゜ ヷヸヹヺ"
string(27) "カーー ヷー カ😀ー"
string(27) "カーー ヷー カ😀ー"
string(19) "ゕゖ ヨリコト"
string(19) "ゕゖ ヨリコト"
string(13) "😀ガアー"
string(16) "😀ｶ゙アー"
string(9) "カーー"
string(17) "Katakana-Hiragana"
string(17) "Hiragana-Katakana"
string(43) "Ａá①が ゛゜ わ゙ゐ゙ゑ゙を゙"
string(43) "Ａá①が ゛゜ わ゙ゐ゙ゑ゙を゙"
string(30) "かああ わ゙ー か😀ー"
string(30) "カーー わ゙ー か😀ー"
string(19) "ゕゖ よりこと"
string(19) "ゕゖ よりこと"
string(13) "😀がああ"
string(16) "😀ｶ゙ああ"
string(9) "カーー"
string(37) "Halfwidth-Fullwidth;Katakana-Hiragana"
string(37) "Hiragana-Katakana;Fullwidth-Halfwidth"
string(50) "Ａａ́①が　゛゜　わ゙ゐ゙ゑ゙を゙"
string(50) "Ａａ́①が　゛゜　わ゙ゐ゙ゑ゙を゙"
string(34) "かああ　わ゙ー　か😀ー"
string(34) "カーー　わ゙ー　か😀ー"
string(21) "ゕゖ　よりこと"
string(21) "ゕゖ　よりこと"
string(13) "😀がああ"
string(16) "😀ｶ゙ああ"
string(9) "カーー"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_keyboard() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['accents', 'Any-Publishing', 'Any-Publishing;Any-Accents'] as $id) {
    $t = clone Transliterator::create($id);
    $inverse = $t->createInverse();
    var_dump($t->id, $inverse->id);
    foreach (["e←'→ ←AE→ ←O/→", "é Æ ǻ Θ ʔ", '"hello"  (tm) <==> 1/2 21/2',
              "😀←.→", '😀" 1/2', "1/23"] as $input) {
        var_dump($t->transliterate($input), $inverse->transliterate($input));
        var_dump($t->transliterate($input, 1));
    }
}
var_dump(transliterator_transliterate('Publishing', '1/23', 0, 3));
"#,
        r#"string(7) "accents"
string(11) "accents-Any"
string(8) "é Æ Ø"
string(26) "e←'→ ←AE→ ←O/→"
string(9) "é Æ Ø"
string(14) "é Æ ǻ Θ ʔ"
string(49) "e←'→ ←AE→ a←*→←'→ ←T→ ←?→"
string(14) "é Æ ǻ Θ ʔ"
string(27) ""hello"  (tm) <==> 1/2 21/2"
string(27) ""hello"  (tm) <==> 1/2 21/2"
string(27) ""hello"  (tm) <==> 1/2 21/2"
string(6) "😀̣"
string(11) "😀←.→"
string(11) "😀←.→"
string(9) "😀" 1/2"
string(9) "😀" 1/2"
string(9) "😀" 1/2"
string(4) "1/23"
string(4) "1/23"
string(4) "1/23"
string(14) "Any-Publishing"
string(14) "Publishing-Any"
string(28) "e←’→ ←AE→ ←O/→"
string(26) "e<--'--> <--AE--> <--O/-->"
string(28) "e←’→ ←AE→ ←O/→"
string(14) "é Æ ǻ Θ ʔ"
string(14) "é Æ ǻ Θ ʔ"
string(14) "é Æ ǻ Θ ʔ"
string(27) "“hello” ™ ⇔ ½ 21/2"
string(27) ""hello"  (tm) <==> 1/2 21/2"
string(25) ""hello” ™ ⇔ ½ 21/2"
string(11) "😀←.→"
string(11) "😀<--.-->"
string(11) "😀←.→"
string(10) "😀” ½"
string(9) "😀" 1/2"
string(8) "😀" ½"
string(4) "1/23"
string(4) "1/23"
string(4) "1/23"
string(26) "Any-Publishing;Any-Accents"
string(26) "Accents-Any;Publishing-Any"
string(16) "e←’→ Æ Ø"
string(26) "e<--'--> <--AE--> <--O/-->"
string(16) "e←’→ Æ Ø"
string(14) "é Æ ǻ Θ ʔ"
string(49) "e<--'--> <--AE--> a<--*--><--'--> <--T--> <--?-->"
string(14) "é Æ ǻ Θ ʔ"
string(27) "“hello” ™ ⇔ ½ 21/2"
string(27) ""hello"  (tm) <==> 1/2 21/2"
string(25) ""hello” ™ ⇔ ½ 21/2"
string(6) "😀̣"
string(11) "😀<--.-->"
string(11) "😀←.→"
string(10) "😀” ½"
string(9) "😀" 1/2"
string(8) "😀" ½"
string(4) "1/23"
string(4) "1/23"
string(4) "1/23"
string(3) "½3"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_latin_ascii() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['Latin - ASCII', 'ASCII-Latin', 'NFD;Latin-ASCII'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["Æé ǻ ﬃ ① ² ½", "Я\u{301}a\u{301}٣\u{301}3\u{301}", "ＡＢ 〇 ∖ ↔",
              "😀a\u{301}", "é\u{e0100}"] as $input) {
        var_dump($t->transliterate($input), $t->transliterate($input, 1));
    }
}
"#,
        r#"string(11) "Latin-ASCII"
string(11) "ASCII-Latin"
string(21) "AEe a ffi ① ²  1/2"
string(21) "Æe a ffi ① ²  1/2"
string(10) "Я́a٣́3"
string(10) "Я́a٣́3"
string(10) "AB 0 \ <->"
string(12) "ＡB 0 \ <->"
string(5) "😀a"
string(5) "😀a"
string(1) "e"
string(6) "é󠄀"
string(11) "ASCII-Latin"
string(11) "Latin-ASCII"
string(21) "Æé ǻ ﬃ ① ² ½"
string(21) "Æé ǻ ﬃ ① ² ½"
string(14) "Я́á٣́3́"
string(14) "Я́á٣́3́"
string(18) "ＡＢ 〇 ∖ ↔"
string(18) "ＡＢ 〇 ∖ ↔"
string(7) "😀á"
string(7) "😀á"
string(6) "é󠄀"
string(6) "é󠄀"
string(15) "NFD;Latin-ASCII"
string(15) "ASCII-Latin;NFC"
string(21) "AEe a ffi ① ²  1/2"
string(21) "Æe a ffi ① ²  1/2"
string(10) "Я́a٣́3"
string(10) "Я́a٣́3"
string(10) "AB 0 \ <->"
string(12) "ＡB 0 \ <->"
string(5) "😀a"
string(5) "😀a"
string(1) "e"
string(6) "é󠄀"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_name() {
    super::assert_php(
        r#"<?php
// requires: intl

$encode = Transliterator::create('Any-NaMe');
$decode = (clone $encode)->createInverse();
var_dump($decode->id, $decode->createInverse()->id);
foreach (["A😀한一", "\0\u{378}\u{e000}\u{fdd0}"] as $input) {
    $name = $encode->transliterate($input);
    var_dump($name, $decode->transliterate($name));
}
foreach (['\N{LATINSMALLLETTERA}', '\N{latin small letter z}', '\N{bad_\N{BELL}}',
          "\\N\u{200e}{\tBELL\u{85}}", '\N{CJK UNIFIED IDEOGRAPH-00000000004E00}',
          '\N{<lead surrogate-D800>}\N{<trail surrogate-DC00>}', '\N{<lead surrogate-D800>}'] as $input) {
    var_dump($decode->transliterate($input), $decode->getErrorCode());
}
var_dump($encode->transliterate("😀A", 0, 1));
var_dump($encode->transliterate("😀A", 1, 2), $encode->getErrorCode());
var_dump(transliterator_transliterate('Name-Any;NFD', '\N{LATIN CAPITAL LETTER A WITH RING ABOVE}'));
"#,
        b"string(8) \"NaMe-Any\"\nstring(8) \"Any-NaMe\"\nstring(96) \"\\N{LATIN CAPITAL LETTER A}\\N{GRINNING FACE}\\N{HANGUL SYLLABLE HAN}\\N{CJK UNIFIED IDEOGRAPH-4E00}\"\nstring(11) \"A\xf0\x9f\x98\x80\xed\x95\x9c\xe4\xb8\x80\"\nstring(89) \"\\N{<control-0000>}\\N{<unassigned-0378>}\\N{<private use area-E000>}\\N{<noncharacter-FDD0>}\"\nstring(9) \"\0\xcd\xb8\xee\x80\x80\xef\xb7\x90\"\nstring(1) \"a\"\nint(0)\nstring(24) \"\\N{latin small letter z}\"\nint(0)\nstring(12) \"\\N{bad_\xf0\x9f\x94\x94}\"\nint(0)\nstring(4) \"\xf0\x9f\x94\x94\"\nint(0)\nstring(3) \"\xe4\xb8\x80\"\nint(0)\nstring(4) \"\xf0\x90\x80\x80\"\nint(0)\nbool(false)\nint(10)\nstring(18) \"\\N{GRINNING FACE}A\"\nbool(false)\nint(10)\nstring(3) \"A\xcc\x8a\"\n",
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_normalization() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['nFc', 'Any-NFD', 'Any-NFKC; nFd;', 'Null', 'Any-NFKD'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $transliterator = Transliterator::create($id, $direction);
        foreach ([$transliterator, clone $transliterator, $transliterator->createInverse()] as $instance) {
            $input = "😀e\u{301}ﬁ";
            var_dump($instance->id, $instance->transliterate($input, 2, 4));
        }
    }
}
var_dump(transliterator_transliterate('NFKD', 'ﬁ'));

foreach (['Remove', 'Any-Remove', 'Null;Any-Remove', 'Remove;NFKD'] as $id) {
    $transliterator = Transliterator::create($id);
    $copy = clone $transliterator;
    $inverse = $copy->createInverse();
    var_dump($copy->id, $copy->transliterate('😀😁', 1, 3));
    var_dump($copy->transliterate('😀é', 1, 2), intl_get_error_code(), $copy->getErrorMessage());
    var_dump($inverse->id, $inverse->transliterate('😀é', 0, 2));
}
var_dump(transliterator_transliterate('Null', '😀é', 1, 2));

$normalizeThenRemove = Transliterator::create('NFKD;Remove');
var_dump($normalizeThenRemove->transliterate('😀ﬁ', 1, 3), $normalizeThenRemove->getErrorCode());

foreach (['NFD', 'NFKC', 'NFKD;NFC'] as $id) {
    $transliterator = Transliterator::create($id);
    foreach (["𝔘\u{301}", "\u{1d15e}x"] as $input) {
        foreach ([[0, 1], [1, 2], [1, 3]] as [$start, $end]) {
            var_dump($transliterator->transliterate($input, $start, $end), $transliterator->getErrorCode());
        }
    }
}

foreach (['FCD', 'Any-FcC', 'FCD;FCC'] as $id) {
    foreach ([Transliterator::FORWARD, Transliterator::REVERSE] as $direction) {
        $t = clone Transliterator::create($id, $direction);
        var_dump($t->id, $t->createInverse()->id);
        foreach (["éḋ\u{327}é", "A\u{327}\u{30A}", "é\u{334}\u{327}", "\u{344}\u{323}\u{334}\u{344}", "𝅗𝅥\u{327}😀"] as $input) {
            var_dump($t->transliterate($input), $t->transliterate($input, 0, 1));
        }
    }
}
"#,
        r#"string(3) "nFc"
string(9) "😀éﬁ"
string(3) "nFc"
string(9) "😀éﬁ"
string(3) "NFD"
string(10) "😀éﬁ"
string(3) "NFD"
string(10) "😀éﬁ"
string(3) "NFD"
string(10) "😀éﬁ"
string(3) "NFC"
string(9) "😀éﬁ"
string(7) "Any-NFD"
string(10) "😀éﬁ"
string(7) "Any-NFD"
string(10) "😀éﬁ"
string(7) "Any-NFC"
string(9) "😀éﬁ"
string(7) "Any-NFC"
string(9) "😀éﬁ"
string(7) "Any-NFC"
string(9) "😀éﬁ"
string(7) "Any-NFD"
string(10) "😀éﬁ"
string(12) "Any-NFKC;nFd"
string(10) "😀éﬁ"
string(12) "Any-NFKC;nFd"
string(10) "😀éﬁ"
string(12) "NFC;Any-NFKD"
string(10) "😀éﬁ"
string(12) "NFC;Any-NFKD"
string(10) "😀éﬁ"
string(12) "NFC;Any-NFKD"
string(10) "😀éﬁ"
string(12) "Any-NFKC;NFD"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(4) "Null"
string(10) "😀éﬁ"
string(8) "Any-NFKD"
string(10) "😀éﬁ"
string(8) "Any-NFKD"
string(10) "😀éﬁ"
string(8) "Any-NFKC"
string(9) "😀éﬁ"
string(8) "Any-NFKC"
string(9) "😀éﬁ"
string(8) "Any-NFKC"
string(9) "😀éﬁ"
string(8) "Any-NFKD"
string(10) "😀éﬁ"
string(2) "fi"
string(6) "Remove"
string(4) "😁"
bool(false)
int(10)
string(86) "Transliterator::transliterate(): Error converting value to UTF-8: U_INVALID_CHAR_FOUND"
string(8) "Any-Null"
string(6) "😀é"
string(10) "Any-Remove"
string(4) "😁"
bool(false)
int(10)
string(86) "Transliterator::transliterate(): Error converting value to UTF-8: U_INVALID_CHAR_FOUND"
string(8) "Any-Null"
string(6) "😀é"
string(15) "Null;Any-Remove"
string(4) "😁"
bool(false)
int(10)
string(86) "Transliterator::transliterate(): Error converting value to UTF-8: U_INVALID_CHAR_FOUND"
string(13) "Any-Null;Null"
string(6) "😀é"
string(11) "Remove;NFKD"
string(4) "😁"
bool(false)
int(10)
string(86) "Transliterator::transliterate(): Error converting value to UTF-8: U_INVALID_CHAR_FOUND"
string(9) "NFKC;Null"
string(6) "😀é"
string(6) "😀é"
bool(false)
int(10)
string(6) "𝔘́"
int(0)
string(6) "𝔘́"
int(0)
string(6) "𝔘́"
int(0)
string(9) "𝅗𝅥x"
int(0)
bool(false)
int(10)
bool(false)
int(10)
string(3) "Ú"
int(0)
bool(false)
int(10)
bool(false)
int(10)
string(9) "𝅗𝅥x"
int(0)
bool(false)
int(10)
bool(false)
int(10)
string(3) "Ú"
int(0)
bool(false)
int(10)
bool(false)
int(10)
string(9) "𝅗𝅥x"
int(0)
bool(false)
int(10)
bool(false)
int(10)
string(3) "FCD"
string(3) "FCD"
string(9) "éḑ̇é"
string(9) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(6) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(8) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(10) "𝅗̧𝅥😀"
string(3) "FCD"
string(3) "FCD"
string(9) "éḑ̇é"
string(9) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(6) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(8) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(10) "𝅗̧𝅥😀"
string(7) "Any-FcC"
string(7) "Any-NFD"
string(9) "éḑ̇é"
string(9) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(6) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(10) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(14) "𝅗̧𝅥😀"
string(7) "Any-NFD"
string(7) "Any-NFC"
string(11) "éḑ̇é"
string(10) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(7) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(10) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(14) "𝅗̧𝅥😀"
string(7) "FCD;FCC"
string(7) "NFD;FCD"
string(9) "éḑ̇é"
string(9) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(6) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(10) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(14) "𝅗̧𝅥😀"
string(7) "NFD;FCD"
string(7) "FCD;NFC"
string(11) "éḑ̇é"
string(10) "éḑ̇é"
string(5) "Å̧"
string(5) "Å̧"
string(7) "ȩ̴́"
string(7) "ȩ̴́"
string(12) "̴̣̈́̈́"
string(10) "̴̣̈́̈́"
string(14) "𝅗̧𝅥😀"
string(14) "𝅗̧𝅥😀"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn transliterator_width() {
    super::assert_php(
        r#"<?php
// requires: intl

foreach (['Fullwidth - halfwidth', 'Halfwidth-Fullwidth', 'Halfwidth-Fullwidth;NFD'] as $id) {
    $t = clone Transliterator::create($id);
    var_dump($t->id, $t->createInverse()->id);
    foreach (["ＡＢＣ！ ￠￣", "ｶﾞｶﾟﾜﾞｦﾞｲﾞｴﾞ", "ガギヷヺヸヹ", "ᄀᆪᄚᄡﾡﾣﾰﾴ", "ｶ\0ﾞ"] as $input) {
        var_dump($t->transliterate($input));
    }
    var_dump($t->transliterate('😀Ａｶﾞ', 1, 5));
    var_dump($t->transliterate('ｶﾞ', 0, 1), $t->transliterate('ｶﾞ', 1, 2));
}
"#,
        b"string(19) \"Fullwidth-halfwidth\"\nstring(19) \"halfwidth-Fullwidth\"\nstring(9) \"ABC! \xc2\xa2\xc2\xaf\"\nstring(36) \"\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb6\xef\xbe\x9f\xef\xbe\x9c\xef\xbe\x9e\xef\xbd\xa6\xef\xbe\x9e\xef\xbd\xb2\xef\xbe\x9e\xef\xbd\xb4\xef\xbe\x9e\"\nstring(30) \"\xef\xbd\xb6\xef\xbe\x9e\xef\xbd\xb7\xef\xbe\x9e\xef\xbe\x9c\xef\xbe\x9e\xef\xbd\xa6\xef\xbe\x9e\xe3\x83\xb8\xe3\x83\xb9\"\nstring(24) \"\xef\xbe\xa1\xef\xbe\xa3\xef\xbe\xb0\xef\xbe\xb4\xef\xbe\xa1\xef\xbe\xa3\xef\xbe\xb0\xef\xbe\xb4\"\nstring(7) \"\xef\xbd\xb6\0\xef\xbe\x9e\"\nstring(13) \"\xf0\x9f\x98\x80\xef\xbc\xa1\xef\xbd\xb6\xef\xbe\x9e\"\nstring(6) \"\xef\xbd\xb6\xef\xbe\x9e\"\nstring(6) \"\xef\xbd\xb6\xef\xbe\x9e\"\nstring(19) \"Halfwidth-Fullwidth\"\nstring(19) \"Fullwidth-Halfwidth\"\nstring(21) \"\xef\xbc\xa1\xef\xbc\xa2\xef\xbc\xa3\xef\xbc\x81\xe3\x80\x80\xef\xbf\xa0\xef\xbf\xa3\"\nstring(27) \"\xe3\x82\xac\xe3\x82\xab\xe3\x82\x9a\xe3\x83\xb7\xe3\x83\xba\xe3\x82\xa4\xe3\x82\x99\xe3\x82\xa8\xe3\x82\x99\"\nstring(18) \"\xe3\x82\xac\xe3\x82\xae\xe3\x83\xb7\xe3\x83\xba\xe3\x83\xb8\xe3\x83\xb9\"\nstring(24) \"\xe1\x84\x80\xe1\x86\xaa\xe1\x84\x9a\xe1\x84\xa1\xe1\x84\x80\xe1\x86\xaa\xe1\x84\x9a\xe1\x84\xa1\"\nstring(7) \"\xe3\x82\xab\0\xe3\x82\x99\"\nstring(10) \"\xf0\x9f\x98\x80\xef\xbc\xa1\xe3\x82\xac\"\nstring(6) \"\xe3\x82\xab\xef\xbe\x9e\"\nstring(6) \"\xef\xbd\xb6\xe3\x82\x99\"\nstring(23) \"Halfwidth-Fullwidth;NFD\"\nstring(23) \"NFC;Fullwidth-Halfwidth\"\nstring(21) \"\xef\xbc\xa1\xef\xbc\xa2\xef\xbc\xa3\xef\xbc\x81\xe3\x80\x80\xef\xbf\xa0\xef\xbf\xa3\"\nstring(36) \"\xe3\x82\xab\xe3\x82\x99\xe3\x82\xab\xe3\x82\x9a\xe3\x83\xaf\xe3\x82\x99\xe3\x83\xb2\xe3\x82\x99\xe3\x82\xa4\xe3\x82\x99\xe3\x82\xa8\xe3\x82\x99\"\nstring(36) \"\xe3\x82\xab\xe3\x82\x99\xe3\x82\xad\xe3\x82\x99\xe3\x83\xaf\xe3\x82\x99\xe3\x83\xb2\xe3\x82\x99\xe3\x83\xb0\xe3\x82\x99\xe3\x83\xb1\xe3\x82\x99\"\nstring(24) \"\xe1\x84\x80\xe1\x86\xaa\xe1\x84\x9a\xe1\x84\xa1\xe1\x84\x80\xe1\x86\xaa\xe1\x84\x9a\xe1\x84\xa1\"\nstring(7) \"\xe3\x82\xab\0\xe3\x82\x99\"\nstring(13) \"\xf0\x9f\x98\x80\xef\xbc\xa1\xe3\x82\xab\xe3\x82\x99\"\nstring(6) \"\xe3\x82\xab\xef\xbe\x9e\"\nstring(6) \"\xef\xbd\xb6\xe3\x82\x99\"\n",
        0,
    );
}

#[cfg(feature = "ext-intl")]
#[test]
fn utf_conversions() {
    super::assert_php(
        r#"<?php
foreach (["", "é", "😀", "a\0b", "\xFF", "\xE2\x82", "\xED\xA0\x80"] as $text) {
    $cases = [
        fn() => MessageFormatter::formatMessage("en", "{0}", [$text]),
        fn() => Transliterator::create("Any-Lower")->transliterate($text),
        fn() => IntlTimeZone::createTimeZone($text)?->getID(),
        fn() => (new IntlDatePatternGenerator("en"))->getBestPattern($text),
    ];
    foreach ($cases as $case) {
        try {
            var_dump($case(), intl_get_error_code());
        } catch (Throwable $error) {
            var_dump(get_class($error), $error->getMessage(), intl_get_error_code());
        }
    }
}
"#,
        b"string(0) \"\"\nint(0)\nstring(0) \"\"\nint(0)\nstring(11) \"Etc/Unknown\"\nint(0)\nstring(0) \"\"\nint(0)\nstring(2) \"\xc3\xa9\"\nint(0)\nstring(2) \"\xc3\xa9\"\nint(0)\nstring(11) \"Etc/Unknown\"\nint(0)\nstring(0) \"\"\nint(0)\nstring(4) \"\xf0\x9f\x98\x80\"\nint(0)\nstring(4) \"\xf0\x9f\x98\x80\"\nint(0)\nstring(11) \"Etc/Unknown\"\nint(0)\nstring(0) \"\"\nint(0)\nstring(3) \"a\0b\"\nint(0)\nstring(3) \"a\0b\"\nint(0)\nstring(11) \"Etc/Unknown\"\nint(0)\nstring(1) \"b\"\nint(0)\nbool(false)\nint(10)\nbool(false)\nint(10)\nNULL\nint(10)\nbool(false)\nint(10)\nbool(false)\nint(10)\nbool(false)\nint(10)\nNULL\nint(10)\nbool(false)\nint(10)\nbool(false)\nint(10)\nbool(false)\nint(10)\nNULL\nint(10)\nbool(false)\nint(10)\n",
        0,
    );
}
