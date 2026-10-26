<?php
// session.use_trans_sid with no session cookie: the id goes into URLs and
// forms through the session URL-Rewriter (session.c:1670)
error_reporting(0); // the ini_set deprecations would send the headers first
ini_set('session.use_trans_sid', '1');
ini_set('session.use_cookies', '0');
ini_set('session.use_only_cookies', '0');
session_id('transsid1234');
session_start();
?>
<a href="/link?a=b">t</a>
<a href="https://other.example/x">u</a>
<form action="x.php"><input name="i"></form>
