<?php
// requires: mbstring
// With zend.multibyte off, an encoding pragma is a compile warning; the
// multibyte conversion itself is covered by ext/mbstring zend_multibyte-*.
declare(encoding="UTF-8");
declare(encoding="ISO-8859-1");
var_dump(bin2hex("テスト"));
