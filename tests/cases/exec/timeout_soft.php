<?php
// max_execution_time: set_time_limit(1) arms the timer, and a userland loop
// observes it at the op the interpreter was about to run
// (zend_execute_API.c:zend_timeout).
set_time_limit(1);
echo "armed\n";
while (true);
