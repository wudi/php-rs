<?php
// A small explicit limit is also the size quoted on the first read error.
var_dump(file_get_contents(__DIR__, false, null, 0, 16384));
