<?php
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
