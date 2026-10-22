<?php
// syslog.c / php_syslog.c (openlog, syslog, closelog) and net.c
// (net_get_interfaces). Without LOG_PERROR the log lines go to the daemon
// only, so nothing here is timestamp- or pid-dependent.
var_dump(openlog("PHPT", 0, LOG_USER));
var_dump(syslog(LOG_WARNING, "First line\nSecond line"));
var_dump(syslog(LOG_WARNING, "A simple \0 message"));
var_dump(syslog(LOG_WARNING, "tab\there \x80"));
var_dump(closelog());
// without openlog() PHP opens the default ident ("php") itself
var_dump(syslog(LOG_WARNING, "implicit openlog"));
var_dump(closelog());

var_dump(ini_get("syslog.filter"), ini_get("syslog.ident"), ini_get("syslog.facility"));

// every interface has a "unicast" list and an "up" flag; the loopback
// address is always present
$ifaces = net_get_interfaces();
var_dump(is_array($ifaces), count($ifaces) > 0);
$found = false;
foreach ($ifaces as $iface) {
    if (!isset($iface["unicast"], $iface["up"])) {
        echo "bad shape\n";
    }
    foreach ($iface["unicast"] as $u) {
        if (($u["address"] ?? null) === "127.0.0.1") {
            $found = true;
        }
    }
}
var_dump($found);
