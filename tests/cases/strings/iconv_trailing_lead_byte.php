<?php
// requires: iconv
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC0"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC1"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\x80"));
var_dump(iconv('UTF-8', 'UTF-16LE', "\xC3"));
