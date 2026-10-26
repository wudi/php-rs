<?php
foreach (['=123', ''] as $s) {
    try { putenv($s); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
putenv('CFGVAR_TEST=1');
var_dump(getenv('CFGVAR_TEST'));
