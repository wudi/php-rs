<?php
// A NEW whose constructor throws releases the half-built object at the throw:
// its destructor is skipped and its handle goes back on the free list
// (LIVE_NEW cleanup in cleanup_live_vars).
class Dtor { public function __destruct() { echo "dtor ran\n"; } }
class Boom { public function __construct() { throw new Exception("boom"); } }

try { new Boom; } catch (Exception $e) { echo $e->getMessage(), "\n"; }
$a = new Dtor;
var_dump(spl_object_id($a));

try { $x = new Boom; } catch (Exception $e) { echo $e->getMessage(), "\n"; }
$b = new Dtor;
var_dump(spl_object_id($b));
