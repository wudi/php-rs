<?php
// hash(): algorithm set, raw output, options, hmac, pbkdf2, hkdf, context
var_dump(hash('md5', 'abc'));
var_dump(bin2hex(hash('sha256', 'abc', true)));
var_dump(hash('murmur3c', 'abc'));
var_dump(hash('murmur3a', 'abc', false, ['seed' => 1234]));
var_dump(hash('xxh3', 'abc', false, ['seed' => 1234]));
var_dump(hash('xxh64', 'abc'));
var_dump(hash_hmac('sha256', 'data', 'key'));
var_dump(hash_pbkdf2('sha1', 'password', 'salt', 2, 20));
var_dump(bin2hex(hash_hkdf('sha256', 'ikm', 16, 'info', 'salt')));
var_dump(hash_equals('abc', 'abc'), hash_equals('abc', 'abd'));
$ctx = hash_init('md5');
hash_update($ctx, 'a');
$copy = hash_copy($ctx);
hash_update($ctx, 'bc');
var_dump(hash_final($ctx), hash_final($copy));
var_dump(count(hash_algos()), count(hash_hmac_algos()));
try { hash('nope', 'x'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { hash_hmac('crc32b', 'x', 'k'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { hash_equals(1, 'x'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
