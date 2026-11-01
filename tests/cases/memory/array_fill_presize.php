<?php
// array_fill pre-sizes its whole bucket table before storing anything
// (array.c array_finit_size_packed/_mixed -> zend_hash_real_finit_*), so the
// limit is checked against that one request and the builtin aborts on entry,
// not after millions of inserts. The figure is HT_SIZE_EX: nTableSize rounded
// up to a power of two, 40 bytes per mixed Bucket + hash slot (16777224 for a
// packed table: 16 per zval + the 8-byte hash slot array).
ini_set('memory_limit', '10M');
var_dump(array_fill(-1, 1024 * 1024, 'x'));
