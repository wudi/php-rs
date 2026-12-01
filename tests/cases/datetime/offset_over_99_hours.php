<?php
// Pinned php-src snprintf's a timezone offset into sizeof("+05:00").
// A 100-hour offset therefore keeps the NUL inside the reported length.
// Format "e" uses a larger buffer and keeps the full text.
$d = DateTime::createFromFormat('O', '+9999');
var_dump($d->getTimezone()->getName());
var_dump($d->format('e'));
var_dump($d->format('P'));
$n = DateTime::createFromFormat('O', '-9999');
var_dump($n->getTimezone()->getName());
$ok = DateTime::createFromFormat('O', '+0200');
var_dump($ok->getTimezone()->getName());
