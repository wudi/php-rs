<?php
// zend_ini_deactivate re-runs a directive's handler at request shutdown with
// the value it had before the runtime change; the trans-sid handlers warn only
// when that value is not the built-in default, so no shutdown line may appear
ini_set('session.trans_sid_hosts', 'php.net');
ini_set('session.trans_sid_tags', 'a=href');
echo session_status() === PHP_SESSION_NONE ? "done\n" : "active\n";