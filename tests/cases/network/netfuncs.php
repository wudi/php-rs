<?php
// ext/standard/network.c + dns.c host/proto/serv lookups: ip2long/long2ip,
// inet_pton/ntop, gethostbyname(l)/byaddr, getprotobyname/number,
// getservbyname/byport, and the failure paths of the dns_* family.
var_dump(ip2long("192.168.1.1"), ip2long("255.255.255.255"), ip2long("abc"), ip2long("1.2.3"));
var_dump(long2ip(3232235777), long2ip(-1), long2ip(0));
var_dump(inet_ntop(str_repeat("\x7f", 4)), inet_ntop(str_repeat("\0", 15) . "\1"));
var_dump(inet_ntop(""), inet_ntop("abc"));
var_dump(inet_pton("127.0.0.1"), bin2hex(inet_pton("::1")));
var_dump(inet_pton("nope"), inet_pton("1.2.3.4.5"));

var_dump(gethostname() !== "");
var_dump(gethostbyname("127.0.0.1"), gethostbyname("no-such-host.invalid"));
var_dump(gethostbynamel("no-such-host.invalid"), gethostbyaddr("no-such.invalid"));

var_dump(getprotobyname("tcp"), getprotobyname("udp"), getprotobyname("nope"));
var_dump(getprotobynumber(6), getprotobynumber(99999));
var_dump(getservbyname("http", "tcp"), getservbyname("nope", "tcp"));
var_dump(getservbyport(80, "tcp"), getservbyport(99999, "tcp"));

// a name the resolver cannot answer: every dns_* entry point fails the same way
var_dump(checkdnsrr("no-such-host.invalid"), dns_check_record("no-such-host.invalid"));
var_dump(dns_get_record("no-such-host.invalid"));
var_dump(getmxrr("no-such-host.invalid", $m), $m);
var_dump(dns_get_mx("no-such-host.invalid", $m, $w), $m, $w);

// argument validation happens before any query
try {
    dns_get_record("x", 123456789);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
