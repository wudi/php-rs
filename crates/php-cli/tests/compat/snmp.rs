#[cfg(feature = "ext-snmp")]
#[test]
fn session_properties() {
    super::Case::new("snmp/session_properties.php", r#"<?php
// requires: snmp

// ZPP treats omitted SNMPv3 arguments as NULL. Reflection exposes the declared
// empty-string defaults.
$session = new SNMP(SNMP::VERSION_3, 'localhost', 'user');
foreach ([
    ['authPriv'],
    ['authNoPriv', 'MD5'],
    ['authPriv', 'MD5', 'test12345'],
    ['authPriv', 'MD5', 'test12345', 'AES'],
] as $args) {
    try {
        $session->setSecurity(...$args);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

$s = new SNMP(SNMP::VERSION_2c, '127.0.0.1', 'public');
try {
    $s->max_oids = "ttt";
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
try {
    $s->max_oids = 0;
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
$s->max_oids = "40";
$s->quick_print = "1";
var_dump($s->max_oids, $s->quick_print);
$s->max_oids = null;
var_dump($s->max_oids);

// bug72479: the crafted quick_print payload must not type-error; the
// reference inside it stays int(1) after GC.
$arr = [1, [1, 2, 3, 4, 5], 3, 4, 5];
$poc = 'a:3:{i:1;N;i:2;O:4:"snmp":1:{s:11:"quick_print";' . serialize($arr) . '}i:1;R:7;}';
$out = unserialize($poc);
gc_collect_cycles();
var_dump($out[1]);
"#)
        .check(r#"SNMP::setSecurity(): Argument #2 ($authProtocol) cannot be null when security level is "authNoPriv" or "authPriv"
SNMP::setSecurity(): Argument #3 ($authPassphrase) cannot be null when security level is "authNoPriv" or "authPriv"
SNMP::setSecurity(): Argument #4 ($privacyProtocol) cannot be null when security level is "authPriv"
SNMP::setSecurity(): Argument #5 ($privacyPassphrase) cannot be null when security level is "authPriv"
Cannot assign string to property SNMP::$max_oids of type ?int
SNMP::$max_oids must be greater than 0 or null
int(40)
bool(true)
NULL
int(1)
"#.as_bytes(), 0);
}
