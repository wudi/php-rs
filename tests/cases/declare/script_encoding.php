<?php
// requires: mbstring
// With multibyte scanning off, an encoding pragma is a compile warning; the
// multibyte conversion itself is covered by the multibyte scanner tests in ext/mbstring.
declare(encoding="UTF-8");
declare(encoding="ISO-8859-1");
var_dump(bin2hex("テスト"));
