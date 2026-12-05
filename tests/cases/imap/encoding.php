<?php
// requires: imap
$sample = "Hello IMAP World!\r\nLine 2 with accents & symbols: =?test?=";
$b64 = imap_binary($sample);
var_dump(imap_base64($b64) === $sample);

$qp = imap_8bit("Price = 100\r\nTrailing space \r\nEnd");
var_dump(imap_qprint($qp) === "Price = 100\r\nTrailing space \r\nEnd");

$iso = "INBOX/Caf\xe9 & Notes";
$u7 = imap_utf7_encode($iso);
var_dump($u7);
var_dump(imap_utf7_decode($u7) === $iso);

$utf8 = "INBOX/收件箱 & Archive/日本語";
$mu7 = imap_utf8_to_mutf7($utf8);
var_dump($mu7);
var_dump(imap_mutf7_to_utf8($mu7) === $utf8);
