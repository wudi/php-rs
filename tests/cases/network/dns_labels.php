<?php
// A zero mask only performs a query when additional records are requested.
var_dump(dns_get_record("a..invalid.", 0));
var_dump(dns_get_record("a..invalid.", 0, $ns), $ns);
var_dump(dns_get_record("a..invalid.", 0, $ns, $extra), $ns, $extra);
var_dump(dns_get_record("a..invalid.", 0, raw: false));
// Invalid wire names fail before any network traffic. The record APIs
// differ in their warnings, return values and treatment of output arrays.
foreach (["a..invalid.", str_repeat("a", 64) . ".invalid.", str_repeat("ab.", 86)] as $name) {
    $authority = $additional = $hosts = $weights = ["old"];
    var_dump(dns_get_record($name, DNS_A, $authority, $additional), $authority, $additional);
    var_dump(dns_check_record($name, "A"));
    var_dump(dns_get_mx($name, $hosts, $weights), $hosts, $weights);
}
try {
    dns_get_record("bad\0name", DNS_A);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
