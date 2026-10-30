<?php
// range pre-sizes a packed table (array.c RANGE_CHECK_*_INIT_ARRAY), so the
// abort names the power-of-two-rounded table, not a Vec doubling.
ini_set('memory_limit', '10M');
var_dump(range(0, 1024 * 1024));
