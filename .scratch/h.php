<?php
function t($f) {
  try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t(fn() => closedir(1));
t(fn() => closedir("x"));
t(fn() => closedir(false));
t(fn() => closedir([]));
t(fn() => closedir(new stdClass));
t(fn() => readdir(1));
t(fn() => rewinddir(1));
t(fn() => closedir(null));
t(fn() => readdir(null));
t(fn() => rewinddir(null));
