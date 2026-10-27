<?php
// getpriority/setpriority round-trip and the error paths
$p = pcntl_getpriority();
var_dump(is_int($p));
var_dump(pcntl_getpriority(0, PRIO_PROCESS) === $p);
var_dump(pcntl_getpriority(posix_getpid(), PRIO_PGRP));
var_dump(pcntl_setpriority(10));
var_dump(pcntl_getpriority());
var_dump(pcntl_setpriority($p));

// process-specific is the same knob
var_dump(pcntl_setpriority(5, 0, PRIO_PROCESS));
var_dump(pcntl_getpriority(0, PRIO_PROCESS));
var_dump(pcntl_setpriority($p, 0, PRIO_PROCESS));

try { pcntl_getpriority(0, 99); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setpriority(0, 0, -1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_getpriority(999999));
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";
var_dump(pcntl_setpriority(0, 999999));
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";
