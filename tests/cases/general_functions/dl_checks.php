<?php
// dl() before any load: the INI gate and the filename checks report first
var_dump(dl('/path/to/module'));
var_dump(dl(str_repeat('a', 1024)));
