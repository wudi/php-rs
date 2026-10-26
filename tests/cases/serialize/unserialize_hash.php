<?php
// unserialize() initializes arrays as mixed tables (var_unserializer.re calls
// zend_hash_real_init_mixed), so debug_zval_dump never prints "packed"
debug_zval_dump(unserialize('a:1:{i:0;O:8:"stdClass":0:{}}'));
debug_zval_dump(unserialize('a:2:{i:0;i:1;i:1;i:2;}'));
debug_zval_dump([1, 2]);
