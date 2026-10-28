<?php
// the GMP object itself: dynamic properties, clone, serialize round trips
$n = gmp_init(0);
$n->{1} = 123;
var_dump($n);
$s = serialize($n);
var_dump($s);
var_dump(unserialize($s));
$m = gmp_init(13);
$m->foo = "bar";
var_dump(serialize($m));
var_dump(unserialize(serialize($m)));
var_dump(unserialize('C:3:"GMP":15:{s:2:"42";a:0:{}}'));
var_dump(unserialize('O:3:"GMP":2:{i:0;s:2:"2a";i:1;a:1:{s:3:"foo";s:3:"bar";}}'));
try { unserialize('O:3:"GMP":0:{}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('O:3:"GMP":1:{i:0;s:0:"";}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('O:3:"GMP":2:{i:0;s:1:"0";i:1;i:0;}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('C:3:"GMP":0:{}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('C:3:"GMP":9:{s:2:"42";}'); } catch (Exception $e) { var_dump($e->getMessage()); }
// clone keeps the value, and the copy is independent
$c = clone $m;
$c->foo = "changed";
var_dump($c->foo, $m->foo, $c == $m);
// dynamic properties affect var_dump but not the number
var_dump(gmp_strval($m));
// class-level facts
var_dump(get_class(gmp_init(1)), gmp_init(1) instanceof GMP);
var_dump(new GMP(7) == gmp_init(7));
