<?php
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
