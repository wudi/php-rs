//! Observations from PHP 8.5 with the enchant extension under -n.

#[test]
fn errors() {
    super::Case::new("enchant/errors.php", r#"<?php
$broker = enchant_broker_init();
try {
    enchant_broker_request_dict($broker, "");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_broker_dict_exists($broker, "");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_broker_set_ordering($broker, "", "");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_broker_set_ordering($broker, "*", "");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_broker_request_dict($broker, "en\0US");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

$pwl = tempnam(sys_get_temp_dir(), "enc");
file_put_contents($pwl, "hello\n");
$dict = enchant_broker_request_pwl_dict($broker, $pwl);
$s = "orig";
try {
    enchant_dict_quick_check($dict, "he\0lo", $s);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
    var_dump($s);
}
try {
    enchant_dict_check($dict, "he\0lo");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

try {
    enchant_broker_free($broker);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

enchant_broker_free_dict($dict);
try {
    enchant_dict_check($dict, "he\0lo");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_dict_check($dict, "hello");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

var_dump(enchant_broker_free($broker));
try {
    enchant_broker_free($broker);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    enchant_broker_request_dict($broker, "");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

try {
    clone enchant_broker_init();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    new EnchantBroker();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

@unlink($pwl);
@unlink($pwl . ".exc");
"#)
        .check(r#"enchant_broker_request_dict(): Argument #2 ($tag) must not be empty
enchant_broker_dict_exists(): Argument #2 ($tag) must not be empty
enchant_broker_set_ordering(): Argument #2 ($tag) must not be empty
enchant_broker_set_ordering(): Argument #3 ($ordering) must not be empty
enchant_broker_request_dict(): Argument #2 ($tag) must not contain any null bytes
enchant_dict_quick_check(): Argument #2 ($word) must not contain any null bytes
string(4) "orig"
enchant_dict_check(): Argument #2 ($word) must not contain any null bytes

Deprecated: Function enchant_broker_free() is deprecated since 8.0, as EnchantBroker objects are freed automatically in Standard input code on line 46
Cannot free EnchantBroker object with open EnchantDictionary objects

Deprecated: Function enchant_broker_free_dict() is deprecated since 8.0, as EnchantDictionary objects are freed automatically in Standard input code on line 51
enchant_dict_check(): Argument #2 ($word) must not contain any null bytes
Invalid or uninitialized EnchantDictionary object

Deprecated: Function enchant_broker_free() is deprecated since 8.0, as EnchantBroker objects are freed automatically in Standard input code on line 63
bool(true)

Deprecated: Function enchant_broker_free() is deprecated since 8.0, as EnchantBroker objects are freed automatically in Standard input code on line 65
Invalid or uninitialized EnchantBroker object
Invalid or uninitialized EnchantBroker object
Trying to clone an uncloneable object of class EnchantBroker
"#.as_bytes(), 0);
}

#[test]
fn lifecycle() {
    super::Case::new(
        "enchant/lifecycle.php",
        r#"<?php
function get_dictionary() {
    $broker = enchant_broker_init();
    $pwl = tempnam(sys_get_temp_dir(), "enc");
    file_put_contents($pwl, "hello\n");
    $dict = enchant_broker_request_pwl_dict($broker, $pwl);
    @unlink($pwl);
    @unlink($pwl . ".exc");
    return $dict;
}

$dict = get_dictionary();
var_dump($dict instanceof EnchantDictionary);
var_dump(enchant_dict_check($dict, "hello"));

$broker = enchant_broker_init();
var_dump($broker instanceof EnchantBroker);
var_dump(enchant_broker_set_ordering($broker, "*", "aspell,myspell"));
"#,
    )
    .check(
        r#"bool(true)
bool(false)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pwl() {
    super::Case::new(
        "enchant/pwl.php",
        r#"<?php
$pwl = tempnam(sys_get_temp_dir(), "enc");
file_put_contents($pwl, "hello\nworld\nphp\n");

$broker = enchant_broker_init();
var_dump(is_object($broker), $broker instanceof EnchantBroker);
var_dump(enchant_broker_get_error($broker));

$dict = enchant_broker_request_pwl_dict($broker, $pwl);
var_dump(is_object($dict), $dict instanceof EnchantDictionary);
var_dump(enchant_dict_check($dict, "hello"));
var_dump(enchant_dict_check($dict, "helo"));
var_dump(enchant_dict_is_added($dict, "hello"));

enchant_dict_add_to_session($dict, "sessionword");
var_dump(enchant_dict_check($dict, "sessionword"));
var_dump(enchant_dict_is_added($dict, "sessionword"));
enchant_dict_remove_from_session($dict, "sessionword");
var_dump(enchant_dict_check($dict, "sessionword"));

$sugg = "keep";
var_dump(enchant_dict_quick_check($dict, "hello", $sugg), $sugg);
var_dump(enchant_dict_quick_check($dict, "helo"));
var_dump(is_array(enchant_dict_suggest($dict, "helo")));

$info = enchant_dict_describe($dict);
var_dump(isset($info["lang"], $info["name"], $info["desc"], $info["file"]));
var_dump(enchant_dict_get_error($dict));

var_dump(enchant_broker_describe($broker) !== []);
var_dump(is_array(enchant_broker_list_dicts($broker)));

@unlink($pwl);
@unlink($pwl . ".exc");
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
array(0) {
}
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_ref() {
    super::Case::new(
        "enchant/typed_ref.php",
        r#"<?php
$pwl = tempnam(sys_get_temp_dir(), "enc");
file_put_contents($pwl, "hello\n");
$broker = enchant_broker_init();
$dict = enchant_broker_request_pwl_dict($broker, $pwl);

function take_array(array &$suggestions): void {
    global $dict;
    var_dump(enchant_dict_quick_check($dict, "hello", $suggestions), $suggestions);
    var_dump(enchant_dict_quick_check($dict, "helo", $suggestions));
    var_dump(is_array($suggestions));
}

$ok = [];
take_array($ok);

function take_int(int &$suggestions): void {
    global $dict;
    try {
        enchant_dict_quick_check($dict, "hello", $suggestions);
        echo "assigned\n";
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}

$n = 1;
take_int($n);
var_dump($n);

@unlink($pwl);
@unlink($pwl . ".exc");
"#,
    )
    .check(
        r#"bool(true)
array(0) {
}
bool(false)
bool(true)
assigned
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}
