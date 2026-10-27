<?php
// requires: posix
// process/ids: plain getters and pid-range errors
var_dump(posix_getpid() > 0);
var_dump(posix_getppid() > 0);
var_dump(posix_getuid() >= 0);
var_dump(posix_geteuid() >= 0);
var_dump(posix_getgid() >= 0);
var_dump(posix_getegid() >= 0);
var_dump(posix_getpgrp() > 0);
var_dump(posix_getpgid(posix_getpid()) > 0);
var_dump(posix_getsid(posix_getpid()) > 0);
var_dump(posix_kill(posix_getpid(), 0));
var_dump(posix_getpgid(-99));
var_dump(posix_getpwuid(-99));
var_dump(posix_getgrgid(-999));
var_dump(posix_errno() != 0);
echo posix_strerror(posix_errno()), "\n";
var_dump(posix_get_last_error());
// the zero-extended INT_MIN in the reference's optimized vararg slot
try { posix_kill(PHP_INT_MAX, 15); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_kill(PHP_INT_MIN, 15); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_getsid(-1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(PHP_INT_MAX, 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(-2, 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(1, PHP_INT_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(1, -2); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
