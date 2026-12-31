#[test]
fn binary_heredoc() {
    super::assert_php(
        r#"<?php
// `b<<<` / `B<<<` are binary heredocs, not a number followed by `<<<`
$s = b<<<END
hello
END;
var_dump($s);
var_dump(B<<<END
world
END);
$n = b<<<'END'
raw $x
END;
var_dump($n);
"#,
        b"string(5) \"hello\"\nstring(5) \"world\"\nstring(6) \"raw $x\"\n",
        0,
    );
}

#[test]
fn buffer_capacity_growth() {
    super::assert_php(
        super::shared::STRINGS_BUFFER_CAPACITY_GROWTH,
        r#"0:0:3:20ff5a:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
8:4080f4b83a4069def24cea1c6b4a6bba2339a4e1f89c435253322b7021a7040d
1:1:4:0020ff5a:6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d
9:329755c4760e51d2a0ec1671e964119c71e384288abe12c66ddf49652cbfffd6
7:7:10:0020ff5a:837885c8f8091aeaeb9ec3c3f85a6ff470a415e610b8ba3e49f9b33c9cf9d619
15:778783370b25202c26b136cac623dbb660a2d3b88d832bb3d35df90c8a0cc9e6
8192:8192:8195:0020ff5a:9f1dcbc35c350d6027f98be0f5c8b43b42ca52b7604459c0c42be3aa88913d47
8200:d85706295bf8f4d3ddbd5a9f2e5fa0a6c83c4129f4414dba8147797071ce44d6
2097153:2097153:2097156:0020ff5a:e9a099c75ef837c28bc91683bee127e463fa0ee10c11fd816f8d2d428c0d610e
2097161:4e53cce6ef1e1984b40c81a1ec740eb5df4382cb26ee06c4168b284c2bbfcde2
8224:8192:f5db4f0145339902a369ebc3d3502118adbbbebe8aff0f31418e04166cd22b8b
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtins() {
    super::assert_php(
        r#"<?php
echo strtolower("AbC"), "|", strtoupper("aBc"), "|", strrev("abc"), "\n";
echo substr("hello world", 6), "|", substr("hello", 1, 3), "|", substr("hello", -3), "|", substr("hello", 0, -1), "\n";
echo implode("-", ["a", "b", "c"]), "\n";
print_r(explode(",", "x,y,z"));
echo trim("  hi  "), "|", trim("xxhixx", "x"), "\n";
echo in_array(2, [1, 2, 3]) ? "y" : "n", in_array("2", [1, 2], true) ? "y" : "n", "\n";
echo max(3, 1, 2), " ", min([4, 2, 9]), " ", abs(-5), "\n";
print_r(array_keys(["a" => 1, "b" => 2]));
echo count([]), strlen(""), "\n";
"#,
        r#"abc|ABC|cba
world|ell|llo|hell
a-b-c
Array
(
    [0] => x
    [1] => y
    [2] => z
)
hi|hi
yn
3 2 5
Array
(
    [0] => a
    [1] => b
)
00
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn error_args() {
    super::assert_php(
        r#"<?php try { sprintf("%s-%s", "a"); } catch (ArgumentCountError $e) { echo "caught"; }"#,
        b"caught",
        0,
    );
}

#[test]
fn heredoc_indentation() {
    super::assert_php(
        r#"<?php
// Flexible heredoc/nowdoc indentation: the closing label's indent is stripped
// from every body line, and a body line that cannot reach it is a parse error.

echo <<<TXT
    a
     b
    TXT;
echo "\n";

// a whitespace-only line does not need the full indentation
echo <<<TXT
    a

    b
    TXT;
echo "\n";

// tabs and spaces in the body must match the closing label's own indent
echo <<<TXT
	a
		b
	TXT;
echo "\n";

// an empty body is fine
var_dump(<<<TXT
TXT);

// a nested heredoc keeps its own indentation
var_dump(<<<OUTER
    [${<<<INNER
        x
        INNER}]
    OUTER);
"#,
        r#"
Deprecated: Using ${expr} (variable variables) in strings is deprecated, use {${expr}} instead in /case.php on line 32
a
 b
a

b
a
	b
string(0) ""

Warning: Undefined variable $x in /case.php on line 33
string(2) "[]"
"#.as_bytes(),
        0,
    );
}

#[test]
fn iconv_trailing_lead_byte() {
    let lead = if cfg!(target_os = "linux") {
        "illegal"
    } else {
        "incomplete multibyte"
    };
    super::assert_php(
        r#"<?php
// requires: iconv
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC0"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC1"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\x80"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC3"));
"#,
        format!(
            r#"
Notice: iconv(): Detected an {lead} character in input string in /case.php on line 3
bool(false)

Notice: iconv(): Detected an {lead} character in input string in /case.php on line 4
bool(false)

Notice: iconv(): Detected an illegal character in input string in /case.php on line 5
bool(false)

Notice: iconv(): Detected an incomplete multibyte character in input string in /case.php on line 6
bool(false)
"#
        )
        .as_bytes(),
        0,
    );
}

#[test]
fn iconv_windows_1258() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    let expected = r#"string(14) "Đắđơư₫"
string(18) "d0e3ecf0f5fdfee2f2"
bool(false)
string(2) "Á"
string(3) "h?i"
string(14) "Đắđơư₫"
string(18) "d0e3ecf0f5fdfee2f2"
bool(false)
string(2) "Á"
string(3) "h?i"
int(2)
int(0)
int(0)
string(4) "21e9"
string(6) "e3ec41"
int(1)
bool(false)
string(5) "Đắ"
string(37) "Subject: =?Windows-1258?Q?=D0=E3=EC?="
string(3) "ắ"
"#;
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let expected = r#"string(15) "Đắđơư₫"
string(18) "d0e3ecf0f5fdfee2f2"
bool(false)
string(3) "Á"
bool(false)
string(15) "Đắđơư₫"
string(18) "d0e3ecf0f5fdfee2f2"
bool(false)
string(3) "Á"
bool(false)
int(3)
int(1)
int(1)
string(2) "21"
string(2) "e3"
int(2)
int(0)
string(6) "Đắ"
string(37) "Subject: =?Windows-1258?Q?=D0=E3=EC?="
string(4) "ắ"
"#;
    super::assert_php(
        r#"<?php
// requires: iconv

foreach (['Windows-1258', 'CP1258'] as $charset) {
    $bytes = "\xd0\xe3\xec\xf0\xf5\xfd\xfe";
    var_dump(iconv($charset, 'UTF-8', $bytes));
    var_dump(bin2hex(iconv('UTF-8', $charset, 'Đắđơư₫ậ')));
    var_dump(@iconv($charset, 'UTF-8', "A\x81\xec"));
    var_dump(iconv($charset, 'UTF-8//IGNORE', "A\x81\xec"));
    var_dump(@iconv('UTF-8', $charset . '//TRANSLIT', 'h色i'));
}

$charset = 'Windows-1258';
$text = "\xe3\xec" . 'A';
var_dump(iconv_strlen($text, $charset));
var_dump(iconv_strlen('A', $charset));
var_dump(iconv_strlen("\xe9", $charset));
var_dump(bin2hex(iconv_substr("!\xe9", 0, 1, $charset)));
var_dump(bin2hex(iconv_substr($text, 0, 1, $charset)));
var_dump(iconv_strpos($text, 'A', 0, $charset));
var_dump(iconv_strpos('A', 'A', 0, $charset));
var_dump(iconv_mime_decode('=?Windows-1258?Q?=D0=E3=EC?=', 0, 'UTF-8'));
var_dump(iconv_mime_encode('Subject', 'Đắ', [
    'input-charset' => 'UTF-8',
    'output-charset' => $charset,
    'scheme' => 'Q',
]));

$stream = fopen('php://temp', 'w+');
stream_filter_append($stream, 'convert.iconv.CP1258.UTF-8', STREAM_FILTER_WRITE);
fwrite($stream, "\xe3");
fwrite($stream, "\xec");
fflush($stream);
rewind($stream);
var_dump(stream_get_contents($stream));
fclose($stream);
"#,
        expected.as_bytes(),
        0,
    );
}

#[test]
fn increment_storage() {
    super::assert_php(
        super::shared::STRINGS_INCREMENT_STORAGE,
        r#"Increment on non-numeric string is deprecated, use str_increment() instead
string(6) "7a5a39"
string(6) "before"
bool(true)
string(8) "61614130"
string(4) "aaA0"
Increment on non-numeric string is deprecated, use str_increment() instead
string(6) "5a7a39"
string(6) "before"
bool(true)
string(8) "41416130"
string(4) "AAa0"
Increment on non-numeric string is deprecated, use str_increment() instead
string(6) "395a7a"
string(6) "before"
bool(true)
string(8) "31304161"
string(4) "10Aa"
Increment on non-numeric string is deprecated, use str_increment() instead
string(2) "7a"
string(6) "before"
bool(true)
string(4) "6161"
string(2) "aa"
Increment on non-numeric string is deprecated, use str_increment() instead
string(4) "4139"
string(6) "before"
bool(true)
string(4) "4230"
string(2) "B0"
Increment on non-numeric string is deprecated, use str_increment() instead
string(8) "41217a39"
string(6) "before"
bool(true)
string(8) "41216130"
str_increment(): Argument #1 ($string) must be composed only of alphanumeric ASCII characters
Increment on non-numeric string is deprecated, use str_increment() instead
string(6) "7a0039"
string(6) "before"
bool(true)
string(6) "7a0030"
str_increment(): Argument #1 ($string) must be composed only of alphanumeric ASCII characters
Increment on non-numeric string is deprecated, use str_increment() instead
string(6) "ff5a39"
string(6) "before"
bool(true)
string(6) "ff4130"
str_increment(): Argument #1 ($string) must be composed only of alphanumeric ASCII characters
Increment on non-numeric string is deprecated, use str_increment() instead
string(0) ""
string(6) "before"
bool(true)
string(2) "31"
str_increment(): Argument #1 ($string) must not be empty
string(6) "393939"
string(6) "before"
bool(true)
int(1000)
string(4) "1000"
string(6) "356536"
string(6) "before"
bool(true)
float(5000001)
string(3) "5e7"
int(12289)
string(7) "AA0aA0a"
string(3) "A0a"
string(3) "Z9z"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_argument_buffers() {
    super::assert_php(
        super::shared::STRINGS_OWNED_ARGUMENT_BUFFERS,
        b"one:7:0\ntwo:9:5:0\nthree:11:8:0\none,two,three\nformat stopped\n",
        0,
    );
}

#[test]
fn owned_operator_producers() {
    super::assert_php(
        super::shared::STRINGS_OWNED_OPERATOR_PRODUCERS,
        r#"404043:797bff00ff:393bbc
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:8a124a69cf619089d231240283defeadfcfd475d75bf6d30c30bd1619ef66f6f
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
4:0c62f876ef1dea830de9f32c2f4b46dd6d74d50d15896e09ef5a2fcd4ac7e1d7
3:d6de60202ff86a476b00c4bc335b82e239085879f896b277eacdbed9f664efae
5:b157dc8dd7e8e6ba8a096d7c19d3406819ab0b01ed86ada7c508c11cd89bcdf0
3:e2e29758ecbd5ced015f5ceec92a94b4776dfcd2ad90a77d46d0c9ad0899c0b3
5:f18302c695e7133b0d462d82f65dd69a93b14b6cbbfd0b80a8406f37c7359003
3:d6de60202ff86a476b00c4bc335b82e239085879f896b277eacdbed9f664efae
5:b157dc8dd7e8e6ba8a096d7c19d3406819ab0b01ed86ada7c508c11cd89bcdf0
3:e2e29758ecbd5ced015f5ceec92a94b4776dfcd2ad90a77d46d0c9ad0899c0b3
5:d11321a2fb22e455d56be9913ebb4bb7264ee68d87816484c42118ce1f81feaa
5:d11321a2fb22e455d56be9913ebb4bb7264ee68d87816484c42118ce1f81feaa
256:5341e6b2646979a70e57653007a1f310169421ec9bdd9f1a5648f75ade005af1
256:3d6876a0146de8576eb2395a858de1213d1b92c65b779df3a331cfd5a4584546
256:3d6876a0146de8576eb2395a858de1213d1b92c65b779df3a331cfd5a4584546
256:cd6816b77f68d70001fc3eaa4d42bdd67cb5973b3151cc5292ecc02a3daac6ab
256:5341e6b2646979a70e57653007a1f310169421ec9bdd9f1a5648f75ade005af1
256:3d6876a0146de8576eb2395a858de1213d1b92c65b779df3a331cfd5a4584546
256:3d6876a0146de8576eb2395a858de1213d1b92c65b779df3a331cfd5a4584546
256:40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
256:40aff2e9d2d8922e47afd4648e6967497158785fbd1da870e7110266bf944880
3:faee935763044f124d7526755a5058a33f9402a595994d59eddd4be8546ff201
8448:968cc2964cae2cfe1f4b8339dff16cce02b6f86190c655da045a4cf59ab2328d
3:4fcf6f06413fe6196e04ecf51c479fd8d1e8ec6536380a56e20b065311b5fb1b
8448:04cf5548393fd7404387f2895bbfdbfc2e2f3a5a05d66fcefd406109313e8473
3:faee935763044f124d7526755a5058a33f9402a595994d59eddd4be8546ff201
8448:968cc2964cae2cfe1f4b8339dff16cce02b6f86190c655da045a4cf59ab2328d
3:4fcf6f06413fe6196e04ecf51c479fd8d1e8ec6536380a56e20b065311b5fb1b
8448:2b787fd8a97e93a673e76a1758cd98d99e7709e0fc2ef029a1a610c6477303cc
8448:2b787fd8a97e93a673e76a1758cd98d99e7709e0fc2ef029a1a610c6477303cc
8192:Increment on non-numeric string is deprecated, use str_increment() instead
::31
8192:Increment on non-numeric string is deprecated, use str_increment() instead
61:61:62
8192:Increment on non-numeric string is deprecated, use str_increment() instead
7a:7a:6161
8192:Increment on non-numeric string is deprecated, use str_increment() instead
5a:5a:4141
8192:Increment on non-numeric string is deprecated, use str_increment() instead
7a7a:7a7a:616161
8192:Increment on non-numeric string is deprecated, use str_increment() instead
5a5a3939:5a5a3939:4141413030
8192:Increment on non-numeric string is deprecated, use str_increment() instead
417a39:417a39:426130
8192:Increment on non-numeric string is deprecated, use str_increment() instead
6139:6139:6230
39:39:3130
3939:3939:313030
8192:Increment on non-numeric string is deprecated, use str_increment() instead
217a:217a:2161
8192:Increment on non-numeric string is deprecated, use str_increment() instead
ff7a:ff7a:ff61
-9223372036854775808:-9223372036854775808:-9223372036854775808
array(1) {
  [0]=>
  int(-9223372036854775808)
}
-100:-100:-100
array(1) {
  [0]=>
  int(-100)
}
-1:-1:-1
array(1) {
  [0]=>
  int(-1)
}
0:0:0
array(1) {
  [0]=>
  int(0)
}
1:1:1
array(1) {
  [0]=>
  int(1)
}
100:100:100
array(1) {
  [0]=>
  int(100)
}
9223372036854775807:9223372036854775807:9223372036854775807
array(1) {
  [0]=>
  int(9223372036854775807)
}
array(4) {
  [0]=>
  int(-100)
  [1]=>
  int(-9223372036854775808)
  [2]=>
  int(0)
  [3]=>
  int(9223372036854775807)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_producers() {
    super::assert_php(
        super::shared::STRINGS_OWNED_PRODUCERS,
        r#"0:0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855:219864b646c70db8a383e6ebb9858c5a54205710b57c161da335ee41a5c10376
1:3:2d28501a66adef190c7f5b220994e76d5cc30f1eb165a8ca6cab56dfd57092fe:55b26c3975a1d852fdabd205c8e8d039051d1e7890e38ea3b01495b17a542e16
5a00ff:6100ff
2:6:6f810b407a6992b452bc357c75901d6ccf291b0edb4d84ecb25f953a422d9a50:2e8d9c8afcaa81c09308672be3c67cf029e92b768e892144208ed422ff5947b4
5a00ff:6100ff
3:9:57a8fd7a0c0a9ce3e8ed0a4f048493498a5343e42e200f1aa1f67b678c308eb6:2f3b100124cf2c116e2464bf5839d61fc6ca5107ff15208a052802bb19a46e17
5a00ff:6100ff
7:21:5df96ed5d6fe500c95d93ac435fce933c5b3032c65b5d84ebd8f2f5fbac3d422:2ed3725f45e5c544bff56203aa5ac7b6196c2ea5ee42222c4ea3ed6fc71941c3
5a00ff:6100ff
8193:24579:52eab724e8ab4f3775ea1c70ce9d5ed0a236af34277c093d47ef777373e6dce4:1db995945f54a3e4f7a43ce719fcda13d48a7f9f2462c4e0d7e384f8848ed401
5a00ff:6100ff
convert:left
convert:right
string(9) "leftright"
string(0) ""
string(0) ""
string(1) "x"
::::::
416c5245414459206c6f774552:616c7265616479206c6f776572:414c5245414459204c4f574552:416c5245414459206c6f774552:616c5245414459206c6f774552:416c5245414459204c6f774552:416c5245414459206c6f774552
ff4162004364:ff6162006364:ff4142004344:ff4162004364:ff4162004364:ff4162004364:ff4162004364
6f6e652d74776f205448524545:6f6e652d74776f207468726565:4f4e452d54574f205448524545:4f6e652d74776f205448524545:6f6e652d74776f205448524545:4f6e652d74776f205448524545:4f6e652d54776f205448524545
"#.as_bytes(),
        0,
    );
}

#[test]
fn pack64() {
    super::assert_php(
        r#"<?php
// unpack's 'i' is a machine int (sign-extended from 32 bits) while 'I' is
// unsigned; pack() converts through zval_get_long, which warns for floats
// that do not fit a long.
print_r(unpack("i", pack("i", -2147483647)));
print_r(unpack("I", pack("I", 4294967295)));
print_r(unpack("i", pack("i", -2147483648)));
var_dump(pack("Q", 0x8000000000000000) === pack("Q", -9223372036854775808));
"#,
        r#"Array
(
    [1] => -2147483647
)
Array
(
    [1] => 4294967295
)
Array
(
    [1] => -2147483648
)

Warning: The float 9.223372036854776E+18 is not representable as an int, cast occurred in /case.php on line 8
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn parse_str() {
    super::assert_php(
        r#"<?php
// parse_str replaces the target, splits names on [ ] and makes spaces/dots '_'
$a = [1, 2, 3];
parse_str("x=1&arr[]=a&arr[4]=b&arr[k]=c&n.a me=2&bad[=3&c", $a);
var_dump($a);
"#,
        r#"array(5) {
  ["x"]=>
  string(1) "1"
  ["arr"]=>
  array(3) {
    [0]=>
    string(1) "a"
    [4]=>
    string(1) "b"
    ["k"]=>
    string(1) "c"
  }
  ["n_a_me"]=>
  string(1) "2"
  ["bad_"]=>
  string(1) "3"
  ["c"]=>
  string(0) ""
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parse_url() {
    super::assert_php(
        r#"<?php
// parse_url splits scheme/user/pass/host/port/path/query/fragment like url.c
foreach ([
    "http://user:pass@host:8080/p/a?q=1#frag",
    "//rel/path",
    "file:///c:/dir/file.txt",
    "mailto:me@example.com",
    "a.com:80/x",
    "http://[::1]:80/",
    "http://host:99999/",
    "http://host:abc/",
    "scheme:",
] as $u) {
    var_dump(parse_url($u));
}
var_dump(parse_url("http://h:81/p", PHP_URL_PORT));
var_dump(parse_url("http://h/p", PHP_URL_PORT));
"#,
        r#"array(8) {
  ["scheme"]=>
  string(4) "http"
  ["host"]=>
  string(4) "host"
  ["port"]=>
  int(8080)
  ["user"]=>
  string(4) "user"
  ["pass"]=>
  string(4) "pass"
  ["path"]=>
  string(4) "/p/a"
  ["query"]=>
  string(3) "q=1"
  ["fragment"]=>
  string(4) "frag"
}
array(2) {
  ["host"]=>
  string(3) "rel"
  ["path"]=>
  string(5) "/path"
}
array(2) {
  ["scheme"]=>
  string(4) "file"
  ["path"]=>
  string(15) "c:/dir/file.txt"
}
array(2) {
  ["scheme"]=>
  string(6) "mailto"
  ["path"]=>
  string(14) "me@example.com"
}
array(3) {
  ["host"]=>
  string(5) "a.com"
  ["port"]=>
  int(80)
  ["path"]=>
  string(2) "/x"
}
array(4) {
  ["scheme"]=>
  string(4) "http"
  ["host"]=>
  string(5) "[::1]"
  ["port"]=>
  int(80)
  ["path"]=>
  string(1) "/"
}
bool(false)
bool(false)
array(1) {
  ["scheme"]=>
  string(6) "scheme"
}
int(81)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn plain_concat() {
    super::assert_php(
        super::shared::STRINGS_PLAIN_CONCAT,
        r#"string(20) "-9223372036854775808"
string(40) "-9223372036854775808-9223372036854775808"
2d39323233333732303336383534373735383038 2d39323233333732303336383534373735383038
302d39323233333732303336383534373735383038 2d3932323333373230333638353437373538303830
7800792d39323233333732303336383534373735383038 2d39323233333732303336383534373735383038780079
ff2d39323233333732303336383534373735383038 2d39323233333732303336383534373735383038ff
cf802d39323233333732303336383534373735383038 2d39323233333732303336383534373735383038cf80
string(2) "-1"
string(4) "-1-1"
2d31 2d31
302d31 2d3130
7800792d31 2d31780079
ff2d31 2d31ff
cf802d31 2d31cf80
string(1) "0"
string(2) "00"
30 30
3030 3030
78007930 30780079
ff30 30ff
cf8030 30cf80
string(1) "7"
string(2) "77"
37 37
3037 3730
78007937 37780079
ff37 37ff
cf8037 37cf80
string(1) "9"
string(2) "99"
39 39
3039 3930
78007939 39780079
ff39 39ff
cf8039 39cf80
string(2) "10"
string(4) "1010"
3130 3130
303130 313030
7800793130 3130780079
ff3130 3130ff
cf803130 3130cf80
string(9) "123456789"
string(18) "123456789123456789"
313233343536373839 313233343536373839
30313233343536373839 31323334353637383930
780079313233343536373839 313233343536373839780079
ff313233343536373839 313233343536373839ff
cf80313233343536373839 313233343536373839cf80
string(19) "9223372036854775807"
string(38) "92233720368547758079223372036854775807"
39323233333732303336383534373735383037 39323233333732303336383534373735383037
3039323233333732303336383534373735383037 3932323333373230333638353437373538303730
78007939323233333732303336383534373735383037 39323233333732303336383534373735383037780079
ff39323233333732303336383534373735383037 39323233333732303336383534373735383037ff
cf8039323233333732303336383534373735383037 39323233333732303336383534373735383037cf80
string(1) "0" interned
string(1) "9" interned
string(10) "xxxxxxxxxx" refcount(6)
string(10) "xxxxxxxxxx" refcount(6)
string(10) "xxxxxxxxxx" refcount(6)
string(10) "xYxxxxxxxx"
string(20) "xxxxxxxxxxxxxxxxxxxx"
string(10) "xxxxxxxxxx"
string(30) "7878787878787878787831323300ff"
Undefined variable $undefined
Array to string conversion
string(1) "1"
string(6) "Array2"
string(1) "3"
string(2) "41"
convert first
convert second
string(11) "firstsecond"
convert throw
failed
string(20) "5b58003a303ae29a915d"
string(1) "0"
string(16) "58003a303ae29a91"
string(20) "5b58003a393ae29a915d"
string(1) "9"
string(16) "58003a393ae29a91"
string(24) "5b58003a2d31323ae29a915d"
string(3) "-12"
string(20) "58003a2d31323ae29a91"
string(58) "5b58003a2d393232333337323033363835343737353830383ae29a915d"
string(20) "-9223372036854775808"
string(54) "58003a2d393232333337323033363835343737353830383ae29a91"
string(56) "5b58003a393232333337323033363835343737353830373ae29a915d"
string(19) "9223372036854775807"
string(52) "58003a393232333337323033363835343737353830373ae29a91"
convert print
332d76616c7565ff2d7072696e74
convert throw
failed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn replacement_order() {
    super::assert_php(
        super::shared::STRINGS_REPLACEMENT_ORDER,
        r#"string(0) ""
int(0)
string(0) ""
int(1)
convert -
string(2) "xA"
int(1)
convert a
convert a
array(2) {
  ["x"]=>
  string(6) "newnew"
  [4]=>
  string(2) "AB"
}
int(3)
convert throw
string(4) "stop"
int(4)
convert pause
string(3) "yyB"
int(3)
string(18) "untoucheduntouched" refcount(4)
string(18) "untoucheduntouched" refcount(4)
int(0)
convert miss
string(18) "untoucheduntouched"
int(0)
string(0) ""
int(0)
string(0) ""
int(1)
convert -
string(2) "xx"
int(2)
convert a
convert a
array(2) {
  ["x"]=>
  string(6) "newnew"
  [4]=>
  string(6) "newnew"
}
int(6)
convert throw
string(4) "stop"
int(4)
convert pause
string(3) "yyy"
int(4)
string(18) "untoucheduntouched" refcount(4)
string(18) "untoucheduntouched" refcount(4)
int(0)
convert miss
string(18) "untoucheduntouched"
int(0)
string(1) "h"
int(8)
string(0) "" interned
string(0) "" refcount(1)
string(1) "x" interned
string(1) "x" refcount(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn search_replace() {
    super::assert_php(
        super::shared::STRINGS_SEARCH_REPLACE,
        r#"4|f
hello php|xxc
3|yyy
Array
(
    [0] => 1
    [1] => 2
    [2] => 3
    [k] => 4
)
[1,"two",3.5,true,null]|{"a":1,"b":[2]}|"q\"\\\n"
1|0.5
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn shared_storage_transfer() {
    super::assert_php(
        super::shared::STRINGS_SHARED_STORAGE_TRANSFER,
        r#"6100ff7a2020202051:6100ff7a
8197:b9f6996b0d6b4ed4667416a28c5bcfa43157426b4e1c2bbc5c53e1e02a10378b
563ec3df0efa4febd79c6b891f5179c82eb21df3d099eecc1048fa83f0e7167d
0840307826bd301ec068cc1621b5637c9102e774ee3a9ec3e82e818f2c378beb
104a2318a9aec4156a67fbf0f16c2abbac5daec47c28b8ae9fa13aeaff695be9
f37828088507d528e7c1db5bab7348abad9f2489962b77b7be19f171cddce06f
18f8d2eb4a387bbc1e37ec099a7326805739bc9c99ecf0f14b808a5bcb65bf49
8193:915ca13ee253a33216a428b3c3fa6313cfd692ab7560573aefbb8e475a1111f0
6100ff7a6100ff7a
6100ff7a30|6100ff7a31|6100ff7a32|6100ff7a33|6100ff7a34|6100ff7a35|6100ff7a36|6100ff7a37|6100ff7a38|6100ff7a39|6100ff7a3130|6100ff7a3131|6100ff7a3132|6100ff7a3133|6100ff7a3134|6100ff7a3135
"#.as_bytes(),
        0,
    );
}

#[test]
fn slice_dispatch() {
    super::assert_php(
        super::shared::STRINGS_SLICE_DISPATCH,
        b"a:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\na:1:{i:0;s:0:\"\";}\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\nstring(0) \"\"\nstring(0) \"\"\nbool(true)\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\na:1:{i:0;s:1:\"a\";}\n\n\n61\n\n61\n61\n\n\n61\n\n61\n61\n\n\n61\n\n61\n61\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\nstring(2) \"61\"\nstring(2) \"41\"\nbool(true)\na:0:{}\na:0:{}\na:2:{i:0;s:1:\"a\";i:1;s:1:\"b\";}\na:3:{i:0;s:1:\"a\";i:1;s:1:\"b\";i:2;s:0:\"\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:2:{i:0;s:1:\"a\";i:1;s:5:\"b::::\";}\na:3:{i:0;s:1:\"a\";i:1;s:1:\"b\";i:2;s:2:\"::\";}\na:4:{i:0;s:1:\"a\";i:1;s:1:\"b\";i:2;s:0:\"\";i:3;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\na:1:{i:0;s:8:\"a::b::::\";}\n\n613a3a623a3a3a\n613a3a623a3a3a3a\n\n61\n613a3a623a3a3a3a\n\n3a\n3a3a\n\n3a\n3a3a\n\n613a3a623a3a3a\n613a3a623a3a3a3a\n\n61\n613a3a623a3a3a3a\n\n3a3a623a3a3a\n3a3a623a3a3a3a\n\n3a\n3a3a623a3a3a3a\n\n3a623a3a3a\n3a623a3a3a3a\n\n3a\n3a623a3a3a3a\n\n\n\n\n\n\nstring(16) \"613a3a623a3a3a3a\"\nstring(16) \"413a3a423a3a3a3a\"\nbool(true)\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:2:{i:0;s:0:\"\";i:1;s:1:\"x\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:2:{i:0;s:0:\"\";i:1;s:3:\"x::\";}\na:3:{i:0;s:0:\"\";i:1;s:1:\"x\";i:2;s:0:\"\";}\na:3:{i:0;s:0:\"\";i:1;s:1:\"x\";i:2;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:2:\"::\";}\na:1:{i:0;s:5:\"::x::\";}\na:1:{i:0;s:5:\"::x::\";}\na:2:{i:0;s:2:\"::\";i:1;s:2:\"::\";}\na:2:{i:0;s:2:\"::\";i:1;s:2:\"::\";}\na:2:{i:0;s:2:\"::\";i:1;s:2:\"::\";}\n\n3a3a783a\n3a3a783a3a\n\n3a\n3a3a783a3a\n\n3a\n3a3a\n\n3a\n3a3a\n\n3a3a783a\n3a3a783a3a\n\n3a\n3a3a783a3a\n\n3a783a\n3a783a3a\n\n3a\n3a783a3a\n\n783a\n783a3a\n\n78\n783a3a\n\n\n\n\n\n\nstring(10) \"3a3a783a3a\"\nstring(10) \"3a3a583a3a\"\nbool(true)\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:0:{}\na:0:{}\na:1:{i:0;s:2:\"xx\";}\na:2:{i:0;s:2:\"xx\";i:1;s:2:\"yy\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:2:{i:0;s:2:\"xx\";i:1;s:3:\"yy\0\";}\na:3:{i:0;s:2:\"xx\";i:1;s:2:\"yy\";i:2;s:0:\"\";}\na:3:{i:0;s:2:\"xx\";i:1;s:2:\"yy\";i:2;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:2:{i:0;s:0:\"\";i:1;s:0:\"\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:1:{i:0;s:6:\"xx\0yy\0\";}\na:2:{i:0;s:0:\"\";i:1;s:5:\"x\0yy\0\";}\na:3:{i:0;s:0:\"\";i:1;s:0:\"\";i:2;s:4:\"\0yy\0\";}\na:3:{i:0;s:0:\"\";i:1;s:0:\"\";i:2;s:4:\"\0yy\0\";}\n\n7878007979\n787800797900\n\n78\n787800797900\n\n79\n7900\n\n79\n7900\n\n7878007979\n787800797900\n\n78\n787800797900\n\n78007979\n7800797900\n\n78\n7800797900\n\n007979\n00797900\n\n00\n00797900\n\n\n\n\n\n\nstring(12) \"787800797900\"\nstring(12) \"585800595900\"\nbool(true)\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:0:{}\na:0:{}\na:1:{i:0;s:0:\"\";}\na:2:{i:0;s:0:\"\";i:1;s:0:\"\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:2:{i:0;s:0:\"\";i:1;s:3:\"aaa\";}\na:3:{i:0;s:0:\"\";i:1;s:0:\"\";i:2;s:1:\"a\";}\na:3:{i:0;s:0:\"\";i:1;s:0:\"\";i:2;s:1:\"a\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\na:1:{i:0;s:5:\"aaaaa\";}\n\n61616161\n6161616161\n\n61\n6161616161\n\n61\n6161\n\n61\n6161\n\n61616161\n6161616161\n\n61\n6161616161\n\n616161\n61616161\n\n61\n61616161\n\n6161\n616161\n\n61\n616161\n\n\n\n\n\n\nstring(10) \"6161616161\"\nstring(10) \"4141414141\"\nbool(true)\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:2:\"\xffA\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:2:{i:0;s:2:\"\xffA\";i:1;s:2:\"B\0\";}\na:2:{i:0;s:2:\"\xffA\";i:1;s:2:\"B\0\";}\na:2:{i:0;s:2:\"\xffA\";i:1;s:2:\"B\0\";}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:5:\"\xffA::B\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:2:{i:0;s:5:\"\xffA::B\";i:1;s:0:\"\";}\na:2:{i:0;s:5:\"\xffA::B\";i:1;s:0:\"\";}\na:2:{i:0;s:5:\"\xffA::B\";i:1;s:0:\"\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:0:{}\na:0:{}\na:0:{}\na:0:{}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\na:1:{i:0;s:6:\"\xffA::B\0\";}\n\nff413a3a42\nff413a3a4200\n\nff\nff413a3a4200\n\n42\n4200\n\n42\n4200\n\nff413a3a42\nff413a3a4200\n\nff\nff413a3a4200\n\n413a3a42\n413a3a4200\n\n41\n413a3a4200\n\n3a3a42\n3a3a4200\n\n3a\n3a3a4200\n\n\n\n\n\n\nstring(12) \"ff613a3a6200\"\nstring(12) \"ff413a3a4200\"\nbool(true)\nexplode(): Argument #1 ($separator) must not be empty\n",
        0,
    );
}

#[test]
fn span_length_overflow() {
    super::assert_php(
        r#"<?php
var_dump(strspn("xabc", "abc", 1, PHP_INT_MAX));
var_dump(strcspn("xabc!", "!", 1, PHP_INT_MAX));
"#,
        b"int(3)\nint(3)\n",
        0,
    );
}

#[test]
fn sprintf() {
    super::assert_php(
        r#"<?php
echo sprintf("%d %s %f", 42, "hi", 1.5), "\n";
echo sprintf("%05.2f|%x|%-6s|", 3.14159, 255, "ab"), "\n";
printf("[%d]\n", 7);
echo number_format(1234567.891, 2), "|", number_format(1234567, 0, ",", " "), "\n";
echo str_repeat("ab", 3), "|", str_pad("x", 5, "0", 1), "|", ucfirst("hello"), "\n";
echo sprintf("%'-6s|", "ab"), "\n";
"#,
        b"42 hi 1.500000\n03.14|ff|ab    |\n[7]\n1,234,567.89|1 234 567\nababab|x0000|Hello\n----ab|\n",
        0,
    );
}

#[test]
fn sprintf_rope() {
    super::assert_php(
        r#"<?php
// compile_func_sprintf: a constant %s/%d/%% format with one argument per
// placeholder compiles to a rope, so no sprintf frame shows up in a trace
function f($v) {
    return sprintf("%s-%d", $v, 5);
}
class NoStr {}

echo f("x"), "\n";
var_dump(sprintf("100%% of %s", "it"), sprintf("%s%%", "x"), sprintf("%s-%d", "a", 5));
var_dump(sprintf("%s", "plain"), sprintf("const"), sprintf("%s/%s", "a", "b"));
try {
    sprintf("%s-%d", new NoStr(), 1);
} catch (Throwable $e) {
    echo $e->getMessage(), "\n", $e->getTraceAsString(), "\n";
}
// a format the optimizer rejects keeps the sprintf frame
try {
    sprintf("%2\$s", new NoStr());
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
var_dump(sprintf("%s-%s", [], []));
// the rope ops keep the line of the last value expression
var_dump(sprintf(
    '%s-%s',
    "a",
    "b"
));
"#,
        r#"x-5
string(10) "100% of it"
string(2) "x%"
string(3) "a-5"
string(5) "plain"
string(5) "const"
string(3) "a/b"
Object of class NoStr could not be converted to string
#0 {main}
3 arguments are required, 2 given

Warning: Array to string conversion in /case.php on line 23

Warning: Array to string conversion in /case.php on line 23
string(11) "Array-Array"
string(3) "a-b"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn str_repeat_overflow() {
    super::assert_php(
        r#"<?php
// `string_safe_falloc` requests `nmemb * size + aligned string header`
// up front. A size_t wrap is PHP's integer-overflow fatal, raised before
// anything is built — this used to abort the process with a Rust capacity
// overflow instead.
echo "before\n";
var_dump(str_repeat("ab", PHP_INT_MAX));
echo "unreachable\n";
"#,
        r#"before

Fatal error: Possible integer overflow in memory allocation (2 * 9223372036854775807 + 32) in /case.php on line 7
Stack trace:
#0 /case.php(7): str_repeat('ab', 9223372036854775807)
#1 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn strcmp_sprintf_scanf() {
    super::assert_php(
        r#"<?php
// strcmp returns memcmp's byte difference, %o/%x/%b ignore precision
// (append2n passes max_width 0), and sscanf's %u wraps like strtoul.
var_dump(strcmp('a', 'A'), strcmp('a', 'a'), strcmp('ab', 'a'));
var_dump(sprintf('%.3o', 5), sprintf('%04.4o', 5), sprintf('%10.4x', 0x123456));
var_dump(substr_compare('abc', 'ABCD', 0, 2), substr_compare('abc', 'abd', 0));
var_dump(sprintf('%.3d', 5), sprintf('%.3s', 'abcde'));
sscanf('18446744073709551615', '%u', $u);
var_dump($u);
sscanf('-5', '%u', $neg);
var_dump($neg);
"#,
        r#"int(32)
int(0)
int(1)
string(0) ""
string(4) "0000"
string(10) "          "
int(32)
int(-1)
string(1) "5"
string(3) "abc"
string(20) "18446744073709551615"
string(20) "18446744073709551611"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_offset_diagnostics() {
    super::assert_php(
        r#"<?php
// check_string_offset / wrong_string_offset_error.
$s = 'abc';
var_dump(isset($s['  1']), $s['  1'] ?? 'miss');
var_dump(isset($s['1a']), $s['1a'] ?? 'miss');
try {
    var_dump($s[[1]] ?? 'miss');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    var_dump(isset($s[new stdClass]));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    $s[1.9] += 1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
        r#"bool(true)
string(1) "b"

Warning: Illegal string offset "1a" in /case.php on line 5
bool(false)
string(1) "b"
TypeError: Cannot access offset of type array on string
bool(false)

Warning: String offset cast occurred in /case.php on line 17
Error: Cannot use assign-op operators with string offsets
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn strncmp_three_way() {
    super::assert_php(
        r#"<?php
// binary_strncmp/strcasecmp: memcmp over the common prefix, then
// THREEWAY_COMPARE on the clamped lengths — never the length difference
var_dump(strncmp("Hello\0world", "Hello\0", 12));
var_dump(strncmp("abc", "abcde", 5));
var_dump(strncmp("abcde", "abc", 5));
var_dump(strncmp("abc", "abc", 5));
var_dump(strncmp("abcde", "abc", PHP_INT_MAX));
var_dump(strncasecmp("HeLLo\0", "hello\0x", 12));
var_dump(strcmp("abc", "abcde"));
var_dump(strcasecmp("AB", "abc"));
"#,
        b"int(1)\nint(-1)\nint(1)\nint(0)\nint(1)\nint(-1)\nint(-1)\nint(-1)\n",
        0,
    );
}

#[test]
fn translation_order() {
    super::assert_php(
        super::shared::STRINGS_TRANSLATION_ORDER,
        r#"long1
long2
short1
string(27) "longchangedlongchangedshort"
throw1
stop
string(8) "nonenone" refcount(4)
string(8) "nonenone" refcount(4)
string(17) "two3three3fourend"
string(0) ""
strtr(): Ignoring replacement of empty string
string(2) "ok"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn url_highlight() {
    super::assert_php(
        r#"<?php
// ext/standard/url.c encode/decode, strtok state, str_rot13, highlight_string
var_dump(rawurlencode("a b~c!d/e?f"));
var_dump(urlencode("a b~c"));
var_dump(rawurldecode("a%20b%zz%2"));
var_dump(urldecode("a+b%20c"));

var_dump(str_rot13("Hello, World! 123 abcXYZ"));
var_dump(str_rot13(""));

$s = "a,b,,c";
var_dump(strtok($s, ","), strtok(","), strtok(","), strtok(","), strtok(","));

var_dump(highlight_string("<?php // x\n\$a = 1; # y\n/* z */ ?>", true));

// the scanner slot survives ordinary statements but a `}` or a list element
// consumes it
/** fn doc */
$x = 1;
function withDoc()
{
}
var_dump((new ReflectionFunction('withDoc'))->getDocComment());
"#,
        r#"string(19) "a%20b~c%21d%2Fe%3Ff"
string(7) "a+b%7Ec"
string(8) "a b%zz%2"
string(5) "a b c"
string(24) "Uryyb, Jbeyq! 123 nopKLM"
string(0) ""
string(1) "a"
string(1) "b"
string(1) "c"
bool(false)
bool(false)
string(374) "<pre><code style="color: #000000"><span style="color: #0000BB">&lt;?php </span><span style="color: #FF8000">// x
</span><span style="color: #0000BB">$a </span><span style="color: #007700">= </span><span style="color: #0000BB">1</span><span style="color: #007700">; </span><span style="color: #FF8000"># y
/* z */ </span><span style="color: #0000BB">?&gt;</span></code></pre>"
string(13) "/** fn doc */"
"#.as_bytes(),
        0,
    );
}

#[test]
fn url_rewriter_form() {
    super::assert_php(
        r#"<?php
// url_scanner_ex.re: the rewriter's default tag lists decide which tags are
// rewritten; only <form> gets the hidden input, and only with form= enabled
var_dump(ini_get("url_rewriter.tags"), ini_get("session.trans_sid_tags"));
var_dump(ini_get("url_rewriter.hosts"), ini_get("session.use_only_cookies"));
ob_start();
output_add_rewrite_var("name", "value");
?>
<form action="" method="get"> </form>
<form action="./foo.php" method="get"></form>
<a href=""> </a>
<a href="./foo.php"> </a>
<?php
ini_set("url_rewriter.tags", "a=href,form=");
output_add_rewrite_var("x", "y");
?>
<a href="./foo.php?a=1"> </a>
<a href="//php.net/foo.php"> </a>
<form action="bad://php.net/x" method="get"></form>
</form>
</form>
</body>
<form action="./bar.php" method="get"></form>
</body>
<?php
ob_end_flush();
"#,
        r#"string(5) "form="
string(32) "a=href,area=href,frame=src,form="
string(0) ""
string(1) "1"
<form action="" method="get"><input type="hidden" name="name" value="value" /><input type="hidden" name="x" value="y" /> </form>
<form action="./foo.php" method="get"><input type="hidden" name="name" value="value" /><input type="hidden" name="x" value="y" /></form>
<a href="?name=value&x=y"> </a>
<a href="./foo.php?name=value&x=y"> </a>
<a href="./foo.php?a=1&name=value&x=y"> </a>
<a href="//php.net/foo.php"> </a>
<form action="bad://php.net/x" method="get"></form>
</form>
</form>
</body>
<form action="./bar.php" method="get"><input type="hidden" name="name" value="value" /><input type="hidden" name="x" value="y" /></form>
</body>
"#.as_bytes(),
        0,
    );
}

#[test]
fn wordwrap_memory_limit() {
    // The allocator rounds the string and its header up to a whole OS page.
    let allocation = (4_294_901_760u64 + 1).next_multiple_of(crate::mem::real_page() as u64);
    super::assert_php(
        r#"<?php
// PHP_FUNCTION(wordwrap) sizes the whole result up front with
// string_safe_falloc before the loop runs, so a 65534-byte text with a
// 65535-byte break accumulates a request past 4 GiB and the limit trips then.
$str = str_repeat('x', 65534);
$str2 = str_repeat('x', 65535);
wordwrap($str, 1, $str2);
echo "unreachable\n";
"#,
        format!(r#"
Fatal error: Allowed memory size of 134217728 bytes exhausted (tried to allocate {allocation} bytes) in /case.php on line 7
Stack trace:
#0 /case.php(7): wordwrap('xxxxxxxxxxxxxxx...', 1, 'xxxxxxxxxxxxxxx...')
#1 {{main}}
"#).as_bytes(),
        255,
    );
}
