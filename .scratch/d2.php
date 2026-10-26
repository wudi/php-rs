<?php
$f = fopen(__FILE__, "r");
try { var_dump(readdir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(rewinddir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(closedir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
fclose($f);
try { var_dump(readdir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(rewinddir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(closedir($f)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(readdir(1)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(readdir("x")); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(closedir(1)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { var_dump(rewinddir([])); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
