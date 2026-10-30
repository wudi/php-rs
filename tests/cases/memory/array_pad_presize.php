<?php
// array_pad pre-sizes the result table (array.c:4895) and the packed/mixed
// choice follows the first insert: a negative size pads first, so a fresh
// table turns packed; a positive one copies a mixed input first, so it stays
// mixed and names 40 bytes per Bucket.
ini_set('memory_limit', '10M');
var_dump(array_pad(['a' => 1], 1024 * 1024, 0));
