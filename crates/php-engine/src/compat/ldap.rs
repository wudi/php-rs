#[cfg(feature = "ext-ldap")]
#[test]
fn constants() {
    let (authcid, authzid, mech, realm) = if cfg!(target_os = "linux") {
        ("NULL", "NULL", "NULL", "NULL")
    } else {
        ("int(24834)", "int(24835)", "int(24832)", "int(24833)")
    };
    super::assert_php(
        r#"<?php
// every constant the reference build defines, and the ones it does not
$names = [
    "LDAP_DEREF_NEVER", "LDAP_DEREF_SEARCHING", "LDAP_DEREF_FINDING", "LDAP_DEREF_ALWAYS",
    "LDAP_MODIFY_BATCH_ADD", "LDAP_MODIFY_BATCH_REMOVE", "LDAP_MODIFY_BATCH_REMOVE_ALL",
    "LDAP_MODIFY_BATCH_REPLACE", "LDAP_MODIFY_BATCH_ATTRIB", "LDAP_MODIFY_BATCH_MODTYPE",
    "LDAP_MODIFY_BATCH_VALUES", "LDAP_OPT_DEREF", "LDAP_OPT_SIZELIMIT", "LDAP_OPT_TIMELIMIT",
    "LDAP_OPT_NETWORK_TIMEOUT", "LDAP_OPT_TIMEOUT", "LDAP_OPT_PROTOCOL_VERSION",
    "LDAP_OPT_ERROR_NUMBER", "LDAP_OPT_REFERRALS", "LDAP_OPT_RESTART", "LDAP_OPT_HOST_NAME",
    "LDAP_OPT_ERROR_STRING", "LDAP_OPT_MATCHED_DN", "LDAP_OPT_SERVER_CONTROLS",
    "LDAP_OPT_CLIENT_CONTROLS", "LDAP_OPT_DEBUG_LEVEL", "LDAP_OPT_DIAGNOSTIC_MESSAGE",
    "LDAP_OPT_X_SASL_MECH", "LDAP_OPT_X_SASL_REALM", "LDAP_OPT_X_SASL_AUTHCID",
    "LDAP_OPT_X_SASL_AUTHZID", "LDAP_OPT_X_SASL_NOCANON", "LDAP_OPT_X_SASL_USERNAME",
    "LDAP_OPT_X_TLS_REQUIRE_CERT", "LDAP_OPT_X_TLS_NEVER", "LDAP_OPT_X_TLS_HARD",
    "LDAP_OPT_X_TLS_DEMAND", "LDAP_OPT_X_TLS_ALLOW", "LDAP_OPT_X_TLS_TRY",
    "LDAP_OPT_X_TLS_CACERTDIR", "LDAP_OPT_X_TLS_CACERTFILE", "LDAP_OPT_X_TLS_CERTFILE",
    "LDAP_OPT_X_TLS_CIPHER_SUITE", "LDAP_OPT_X_TLS_KEYFILE", "LDAP_OPT_X_TLS_RANDOM_FILE",
    "LDAP_OPT_X_TLS_CRLCHECK", "LDAP_OPT_X_TLS_CRL_NONE", "LDAP_OPT_X_TLS_CRL_PEER",
    "LDAP_OPT_X_TLS_CRL_ALL", "LDAP_OPT_X_TLS_DHFILE", "LDAP_OPT_X_TLS_CRLFILE",
    "LDAP_OPT_X_TLS_PROTOCOL_MIN", "LDAP_OPT_X_TLS_PROTOCOL_SSL2",
    "LDAP_OPT_X_TLS_PROTOCOL_SSL3", "LDAP_OPT_X_TLS_PROTOCOL_TLS1_0",
    "LDAP_OPT_X_TLS_PROTOCOL_TLS1_1", "LDAP_OPT_X_TLS_PROTOCOL_TLS1_2",
    "LDAP_OPT_X_TLS_PROTOCOL_TLS1_3", "LDAP_OPT_X_TLS_PROTOCOL_MAX", "LDAP_OPT_X_TLS_PACKAGE",
    "LDAP_OPT_X_KEEPALIVE_IDLE", "LDAP_OPT_X_KEEPALIVE_PROBES",
    "LDAP_OPT_X_KEEPALIVE_INTERVAL", "LDAP_ESCAPE_FILTER", "LDAP_ESCAPE_DN",
    "LDAP_EXOP_START_TLS", "LDAP_EXOP_MODIFY_PASSWD", "LDAP_EXOP_REFRESH",
    "LDAP_EXOP_WHO_AM_I", "LDAP_EXOP_TURN", "LDAP_CONTROL_MANAGEDSAIT",
    "LDAP_CONTROL_PROXY_AUTHZ", "LDAP_CONTROL_SUBENTRIES", "LDAP_CONTROL_VALUESRETURNFILTER",
    "LDAP_CONTROL_ASSERT", "LDAP_CONTROL_PRE_READ", "LDAP_CONTROL_POST_READ",
    "LDAP_CONTROL_SORTREQUEST", "LDAP_CONTROL_SORTRESPONSE", "LDAP_CONTROL_PAGEDRESULTS",
    "LDAP_CONTROL_AUTHZID_REQUEST", "LDAP_CONTROL_AUTHZID_RESPONSE", "LDAP_CONTROL_SYNC",
    "LDAP_CONTROL_SYNC_STATE", "LDAP_CONTROL_SYNC_DONE", "LDAP_CONTROL_DONTUSECOPY",
    "LDAP_CONTROL_PASSWORDPOLICYREQUEST", "LDAP_CONTROL_PASSWORDPOLICYRESPONSE",
    "LDAP_CONTROL_X_INCREMENTAL_VALUES", "LDAP_CONTROL_X_DOMAIN_SCOPE",
    "LDAP_CONTROL_X_PERMISSIVE_MODIFY", "LDAP_CONTROL_X_SEARCH_OPTIONS",
    "LDAP_CONTROL_X_TREE_DELETE", "LDAP_CONTROL_X_EXTENDED_DN", "LDAP_CONTROL_VLVREQUEST",
    "LDAP_CONTROL_VLVRESPONSE",
    // not defined in this build
    "LDAP_T61_TO_8859", "GSLC_SSL_NO_AUTH", "LDAP_OPT_NETWORK_TIMEOUT_X",
];
sort($names);
foreach ($names as $n) {
    echo $n, " => ";
    var_dump(defined($n) ? constant($n) : null);
}
"#,
        format!(
            r#"GSLC_SSL_NO_AUTH => NULL
LDAP_CONTROL_ASSERT => string(12) "1.3.6.1.1.12"
LDAP_CONTROL_AUTHZID_REQUEST => string(24) "2.16.840.1.113730.3.4.16"
LDAP_CONTROL_AUTHZID_RESPONSE => string(24) "2.16.840.1.113730.3.4.15"
LDAP_CONTROL_DONTUSECOPY => string(12) "1.3.6.1.1.22"
LDAP_CONTROL_MANAGEDSAIT => string(23) "2.16.840.1.113730.3.4.2"
LDAP_CONTROL_PAGEDRESULTS => string(22) "1.2.840.113556.1.4.319"
LDAP_CONTROL_PASSWORDPOLICYREQUEST => string(25) "1.3.6.1.4.1.42.2.27.8.5.1"
LDAP_CONTROL_PASSWORDPOLICYRESPONSE => string(25) "1.3.6.1.4.1.42.2.27.8.5.1"
LDAP_CONTROL_POST_READ => string(14) "1.3.6.1.1.13.2"
LDAP_CONTROL_PRE_READ => string(14) "1.3.6.1.1.13.1"
LDAP_CONTROL_PROXY_AUTHZ => string(24) "2.16.840.1.113730.3.4.18"
LDAP_CONTROL_SORTREQUEST => string(22) "1.2.840.113556.1.4.473"
LDAP_CONTROL_SORTRESPONSE => string(22) "1.2.840.113556.1.4.474"
LDAP_CONTROL_SUBENTRIES => string(23) "1.3.6.1.4.1.4203.1.10.1"
LDAP_CONTROL_SYNC => string(24) "1.3.6.1.4.1.4203.1.9.1.1"
LDAP_CONTROL_SYNC_DONE => string(24) "1.3.6.1.4.1.4203.1.9.1.3"
LDAP_CONTROL_SYNC_STATE => string(24) "1.3.6.1.4.1.4203.1.9.1.2"
LDAP_CONTROL_VALUESRETURNFILTER => string(23) "1.2.826.0.1.3344810.2.3"
LDAP_CONTROL_VLVREQUEST => string(23) "2.16.840.1.113730.3.4.9"
LDAP_CONTROL_VLVRESPONSE => string(24) "2.16.840.1.113730.3.4.10"
LDAP_CONTROL_X_DOMAIN_SCOPE => string(23) "1.2.840.113556.1.4.1339"
LDAP_CONTROL_X_EXTENDED_DN => string(22) "1.2.840.113556.1.4.529"
LDAP_CONTROL_X_INCREMENTAL_VALUES => string(22) "1.2.840.113556.1.4.802"
LDAP_CONTROL_X_PERMISSIVE_MODIFY => string(23) "1.2.840.113556.1.4.1413"
LDAP_CONTROL_X_SEARCH_OPTIONS => string(23) "1.2.840.113556.1.4.1340"
LDAP_CONTROL_X_TREE_DELETE => string(22) "1.2.840.113556.1.4.805"
LDAP_DEREF_ALWAYS => int(3)
LDAP_DEREF_FINDING => int(2)
LDAP_DEREF_NEVER => int(0)
LDAP_DEREF_SEARCHING => int(1)
LDAP_ESCAPE_DN => int(2)
LDAP_ESCAPE_FILTER => int(1)
LDAP_EXOP_MODIFY_PASSWD => string(23) "1.3.6.1.4.1.4203.1.11.1"
LDAP_EXOP_REFRESH => string(26) "1.3.6.1.4.1.1466.101.119.1"
LDAP_EXOP_START_TLS => string(22) "1.3.6.1.4.1.1466.20037"
LDAP_EXOP_TURN => string(12) "1.3.6.1.1.19"
LDAP_EXOP_WHO_AM_I => string(23) "1.3.6.1.4.1.4203.1.11.3"
LDAP_MODIFY_BATCH_ADD => int(1)
LDAP_MODIFY_BATCH_ATTRIB => string(6) "attrib"
LDAP_MODIFY_BATCH_MODTYPE => string(7) "modtype"
LDAP_MODIFY_BATCH_REMOVE => int(2)
LDAP_MODIFY_BATCH_REMOVE_ALL => int(18)
LDAP_MODIFY_BATCH_REPLACE => int(3)
LDAP_MODIFY_BATCH_VALUES => string(6) "values"
LDAP_OPT_CLIENT_CONTROLS => int(19)
LDAP_OPT_DEBUG_LEVEL => int(20481)
LDAP_OPT_DEREF => int(2)
LDAP_OPT_DIAGNOSTIC_MESSAGE => int(50)
LDAP_OPT_ERROR_NUMBER => int(49)
LDAP_OPT_ERROR_STRING => int(50)
LDAP_OPT_HOST_NAME => int(48)
LDAP_OPT_MATCHED_DN => int(51)
LDAP_OPT_NETWORK_TIMEOUT => int(20485)
LDAP_OPT_NETWORK_TIMEOUT_X => NULL
LDAP_OPT_PROTOCOL_VERSION => int(17)
LDAP_OPT_REFERRALS => int(8)
LDAP_OPT_RESTART => int(9)
LDAP_OPT_SERVER_CONTROLS => int(18)
LDAP_OPT_SIZELIMIT => int(3)
LDAP_OPT_TIMELIMIT => int(4)
LDAP_OPT_TIMEOUT => int(20482)
LDAP_OPT_X_KEEPALIVE_IDLE => int(25344)
LDAP_OPT_X_KEEPALIVE_INTERVAL => int(25346)
LDAP_OPT_X_KEEPALIVE_PROBES => int(25345)
LDAP_OPT_X_SASL_AUTHCID => {authcid}
LDAP_OPT_X_SASL_AUTHZID => {authzid}
LDAP_OPT_X_SASL_MECH => {mech}
LDAP_OPT_X_SASL_NOCANON => int(24843)
LDAP_OPT_X_SASL_REALM => {realm}
LDAP_OPT_X_SASL_USERNAME => int(24844)
LDAP_OPT_X_TLS_ALLOW => int(3)
LDAP_OPT_X_TLS_CACERTDIR => int(24579)
LDAP_OPT_X_TLS_CACERTFILE => int(24578)
LDAP_OPT_X_TLS_CERTFILE => int(24580)
LDAP_OPT_X_TLS_CIPHER_SUITE => int(24584)
LDAP_OPT_X_TLS_CRLCHECK => int(24587)
LDAP_OPT_X_TLS_CRLFILE => int(24592)
LDAP_OPT_X_TLS_CRL_ALL => int(2)
LDAP_OPT_X_TLS_CRL_NONE => int(0)
LDAP_OPT_X_TLS_CRL_PEER => int(1)
LDAP_OPT_X_TLS_DEMAND => int(2)
LDAP_OPT_X_TLS_DHFILE => int(24590)
LDAP_OPT_X_TLS_HARD => int(1)
LDAP_OPT_X_TLS_KEYFILE => int(24581)
LDAP_OPT_X_TLS_NEVER => int(0)
LDAP_OPT_X_TLS_PACKAGE => int(24593)
LDAP_OPT_X_TLS_PROTOCOL_MAX => int(24603)
LDAP_OPT_X_TLS_PROTOCOL_MIN => int(24583)
LDAP_OPT_X_TLS_PROTOCOL_SSL2 => int(512)
LDAP_OPT_X_TLS_PROTOCOL_SSL3 => int(768)
LDAP_OPT_X_TLS_PROTOCOL_TLS1_0 => int(769)
LDAP_OPT_X_TLS_PROTOCOL_TLS1_1 => int(770)
LDAP_OPT_X_TLS_PROTOCOL_TLS1_2 => int(771)
LDAP_OPT_X_TLS_PROTOCOL_TLS1_3 => int(772)
LDAP_OPT_X_TLS_RANDOM_FILE => int(24585)
LDAP_OPT_X_TLS_REQUIRE_CERT => int(24582)
LDAP_OPT_X_TLS_TRY => int(4)
LDAP_T61_TO_8859 => NULL
"#
        )
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ldap")]
#[test]
fn err2str() {
    super::assert_php(
        r#"<?php
// ldap_err2str() covers the LDAP result-code range
foreach ([0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 16, 32, 34, 48, 49, 50, 51, 52, 53, 60, 65, 68, 80, 81, 999] as $e) {
    var_dump($e, ldap_err2str($e));
}
"#,
        r#"int(0)
string(7) "Success"
int(1)
string(16) "Operations error"
int(2)
string(14) "Protocol error"
int(3)
string(19) "Time limit exceeded"
int(4)
string(19) "Size limit exceeded"
int(5)
string(13) "Compare False"
int(6)
string(12) "Compare True"
int(7)
string(35) "Authentication method not supported"
int(8)
string(34) "Strong(er) authentication required"
int(10)
string(8) "Referral"
int(11)
string(29) "Administrative limit exceeded"
int(12)
string(33) "Critical extension is unavailable"
int(16)
string(17) "No such attribute"
int(32)
string(14) "No such object"
int(34)
string(17) "Invalid DN syntax"
int(48)
string(28) "Inappropriate authentication"
int(49)
string(19) "Invalid credentials"
int(50)
string(19) "Insufficient access"
int(51)
string(14) "Server is busy"
int(52)
string(21) "Server is unavailable"
int(53)
string(30) "Server is unwilling to perform"
int(60)
string(13) "Unknown error"
int(65)
string(22) "Object class violation"
int(68)
string(14) "Already exists"
int(80)
string(43) "Other (e.g., implementation specific) error"
int(81)
string(13) "Unknown error"
int(999)
string(13) "Unknown error"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ldap")]
#[test]
fn escape() {
    super::assert_php(
        r#"<?php
// ldap_escape() over the four flag combinations and the ignore list
$subjects = ["foo=bar(baz)*", "cn=John Doe,dc=example", "a\\b*c(d)e\0f", "  pad  ", ""];
foreach ($subjects as $s) {
    foreach ([0, LDAP_ESCAPE_FILTER, LDAP_ESCAPE_DN, LDAP_ESCAPE_FILTER | LDAP_ESCAPE_DN] as $f) {
        var_dump(bin2hex(ldap_escape($s, "", $f)));
    }
    var_dump(bin2hex(ldap_escape($s, "abc", LDAP_ESCAPE_FILTER)));
}
"#,
        r#"string(78) "5c36365c36665c36665c33645c36325c36315c37325c32385c36325c36315c37615c32395c3261"
string(38) "666f6f3d6261725c323862617a5c32395c3261"
string(30) "666f6f5c33646261722862617a292a"
string(42) "666f6f5c33646261725c323862617a5c32395c3261"
string(38) "666f6f3d6261725c323862617a5c32395c3261"
string(132) "5c36335c36655c33645c34615c36665c36385c36655c32305c34345c36665c36355c32635c36345c36335c33645c36355c37385c36315c36645c37305c36635c3635"
string(44) "636e3d4a6f686e20446f652c64633d6578616d706c65"
string(56) "636e5c33644a6f686e20446f655c326364635c33646578616d706c65"
string(56) "636e5c33644a6f686e20446f655c326364635c33646578616d706c65"
string(44) "636e3d4a6f686e20446f652c64633d6578616d706c65"
string(66) "5c36315c35635c36325c32615c36335c32385c36345c32395c36355c30305c3636"
string(42) "615c3563625c3261635c3238645c3239655c303066"
string(26) "615c3563622a63286429650066"
string(42) "615c3563625c3261635c3238645c3239655c303066"
string(42) "615c3563625c3261635c3238645c3239655c303066"
string(42) "5c32305c32305c37305c36315c36345c32305c3230"
string(14) "20207061642020"
string(22) "5c323020706164205c3230"
string(22) "5c323020706164205c3230"
string(14) "20207061642020"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ldap")]
#[test]
fn explode_dn() {
    super::assert_php(
        r#"<?php
// ldap_explode_dn() / ldap_dn2ufn() are pure string helpers
foreach ([0, 1] as $with_attrib) {
    var_dump(ldap_explode_dn("cn=John Doe,dc=example,dc=com", $with_attrib));
    var_dump(ldap_explode_dn("cn=a\\,b,dc=x", $with_attrib));
    var_dump(ldap_explode_dn("", $with_attrib));
}
var_dump(ldap_dn2ufn("cn=John Doe,dc=example,dc=com"));
var_dump(ldap_dn2ufn(""));
"#,
        r#"array(4) {
  ["count"]=>
  int(3)
  [0]=>
  string(11) "cn=John Doe"
  [1]=>
  string(10) "dc=example"
  [2]=>
  string(6) "dc=com"
}
array(3) {
  ["count"]=>
  int(2)
  [0]=>
  string(8) "cn=a\2Cb"
  [1]=>
  string(4) "dc=x"
}
array(1) {
  ["count"]=>
  int(0)
}
array(4) {
  ["count"]=>
  int(3)
  [0]=>
  string(8) "John Doe"
  [1]=>
  string(7) "example"
  [2]=>
  string(3) "com"
}
array(3) {
  ["count"]=>
  int(2)
  [0]=>
  string(5) "a\2Cb"
  [1]=>
  string(1) "x"
}
array(1) {
  ["count"]=>
  int(0)
}
string(21) "John Doe, example.com"
string(0) ""
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ldap")]
#[test]
fn control_ber() {
    super::assert_php(
        r#"<?php
// requires: ldap
// Setting and reading controls uses no network connection.
$link = ldap_connect("ldap://127.0.0.1");
function control($oid, $input) {
    global $link;
    if (!ldap_set_option($link, LDAP_OPT_SERVER_CONTROLS, [
        ['oid' => $oid, 'value' => $input, 'iscritical' => true]
    ])) {
        echo "rejected\n";
        return;
    }
    ldap_get_option($link, LDAP_OPT_SERVER_CONTROLS, $controls);
    $value = $controls[$oid]['value'];
    if (is_string($value)) {
        echo bin2hex($value), "\n";
    } else {
        var_dump($value);
    }
}

foreach ([
    '', 'cn=*', '(cn=A\00*)', '(sn=hi\*)', '(cn=*ab*b\2ac*end)',
    '((cn=one) (sn=two))', '(uidNumber>=127)(sn<=x)(cn~=y)',
    '(cn;lang-en:caseExactMatch:=Sue)', '(:1.2.3:=x)', "cn=first\0tail",
    '(cn=' . str_repeat('x', 128) . ')', '(cn=**)', '(cn=\2)', '(cn=x',
] as $filter) {
    control(LDAP_CONTROL_VALUESRETURNFILTER, ['filter' => $filter]);
}
foreach ([[], ['cn'], ["cn\0extra", 'sn'], [1 => 'sn']] as $attrs) {
    control(LDAP_CONTROL_PRE_READ, ['attrs' => $attrs]);
}
// A search entry with two binary values, followed by an empty set.
$entry = hex2bin('641804003014300c0402636e3106040261000400300404003100');
control(LDAP_CONTROL_POST_READ, $entry);
control(LDAP_CONTROL_PRE_READ, substr($entry, 0, -1));
control(LDAP_CONTROL_VLVREQUEST, [
    'before' => 128, 'after' => -129, 'offset' => 256, 'count' => 0, 'context' => "a\0b",
]);
control(LDAP_CONTROL_VLVREQUEST, ['before' => 1, 'after' => 2, 'attrvalue' => "\0v"]);
control(LDAP_CONTROL_VLVRESPONSE, hex2bin('300d02010102010a0a010004020058'));
control(LDAP_CONTROL_VLVRESPONSE, hex2bin('3003020101'));
var_dump(ldap_errno($link));
var_dump(ldap_set_option(null, LDAP_OPT_SERVER_CONTROLS, [[
    'oid' => LDAP_CONTROL_VLVREQUEST,
    'value' => ['before' => 0, 'after' => 0, 'attrvalue' => 'cn'],
]]));
"#,
        b"3000\n\
30048702636e\n\
300ca40a0402636e300480024100\n\
300ba3090402736e040368692a\n\
3016a4140402636e300e810261628103622a638203656e64\n\
3016a3090402636e04036f6e65a3090402736e040374776f\n\
3024a51004097569644e756d6265720403313237a6070402736e040178a8070402636e040179\n\
3023a921810e6361736545786163744d61746368820a636e3b6c616e672d656e8303537565\n\
300ca90a8105312e322e33830178\n\
300da30b0402636e04056669727374\n\
30818aa381870402636e0481807878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878\n\
\n\
Warning: ldap_set_option(): Failed to create control value: Bad ValuesReturnFilter: (cn=**) in /case.php on line 7\n\
rejected\n\
\n\
Warning: ldap_set_option(): Failed to create control value: Bad ValuesReturnFilter: (cn=\\2) in /case.php on line 7\n\
rejected\n\
\n\
Warning: ldap_set_option(): Failed to create control value: Bad ValuesReturnFilter: (cn=x in /case.php on line 7\n\
rejected\n\
NULL\n\
NULL\n\
array(1) {\n\
\x20\x20[\"dn\"]=>\n\
\x20\x20string(2) \"cn\"\n\
}\n\
\n\
Warning: ldap_set_option(): Failed to encode attribute list in /case.php on line 7\n\
rejected\n\
array(2) {\n\
\x20\x20[\"dn\"]=>\n\
\x20\x20string(0) \"\"\n\
\x20\x20[\"cn\"]=>\n\
\x20\x20array(2) {\n\
\x20\x20\x20\x20[0]=>\n\
\x20\x20\x20\x20string(2) \"a\x00\"\n\
\x20\x20\x20\x20[1]=>\n\
\x20\x20\x20\x20string(0) \"\"\n\
\x20\x20}\n\
}\n\
NULL\n\
3016020200800202ff7fa007020201000201000403610062\n\
300a02010102010281020076\n\
array(4) {\n\
\x20\x20[\"target\"]=>\n\
\x20\x20int(1)\n\
\x20\x20[\"count\"]=>\n\
\x20\x20int(10)\n\
\x20\x20[\"errcode\"]=>\n\
\x20\x20int(0)\n\
\x20\x20[\"context\"]=>\n\
\x20\x20string(2) \"\x00X\"\n\
}\n\
NULL\n\
int(-4)\n\
\n\
Warning: ldap_set_option(): Failed to create VLV control value: Bad parameter to an ldap routine (-9) in /case.php on line 44\n\
bool(false)\n",
        0,
    );
}

#[cfg(feature = "ext-ldap")]
#[test]
fn validation_errors() {
    super::assert_php(
        r#"<?php
// requires: ldap
$link = ldap_connect('ldap://127.0.0.1');
foreach ([LDAP_OPT_SERVER_CONTROLS, LDAP_OPT_CLIENT_CONTROLS] as $option) {
    try {
        ldap_set_option($link, $option, 'invalid');
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach ([
    ['attrib' => 'cn', 'modtype' => new stdClass(), 'values' => ['x']],
    ['attrib' => 'cn', 'modtype' => LDAP_MODIFY_BATCH_ADD, 'values' => 123],
] as $change) {
    try {
        ldap_modify_batch($link, 'cn=example', [$change]);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        r#"ldap_set_option(): Argument #3 ($value) must be of type array for the LDAP_OPT_CLIENT_CONTROLS option, string given
ldap_set_option(): Argument #3 ($value) must be of type array for the LDAP_OPT_CLIENT_CONTROLS option, string given
ldap_modify_batch(): Argument #3 ($modifications_info) the value for option "modtype" must be of type int, string given
ldap_modify_batch(): Argument #3 ($modifications_info) the value for option "values" must be of type array, string given
"#.as_bytes(),
        0,
    );
}
