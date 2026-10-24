<?php
// the variadic parameter has no arg_info, so its arguments never carry a
// "($name)" suffix (zend_execute_API.c:643)
try { array_diff([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_merge(2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_replace([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_map(null, [], 1); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_map(null, 1); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

function f(array ...$a) {}
try { f([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
function g(array $x, array ...$a) {}
try { g([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// a named arg that misses every parameter is the variadic, arg #num_args+1
function h(&...$a) {}
try { h(1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
function w(array $a, &...$b) {}
try { w(b: 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { w(a: [1], c: 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }

function v(&...$x) {}
call_user_func('v', 1);
call_user_func_array('v', [1]);
