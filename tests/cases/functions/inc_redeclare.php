<?php
// do_bind_function_error reports the file:line of the earlier declaration,
// even when it came from a different compilation unit
include __DIR__ . '/inc_redeclare/helper.inc';
include __DIR__ . '/inc_redeclare/helper.inc';
