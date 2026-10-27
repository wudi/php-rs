<?php
try { var_dump(php_uname('')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('test')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('z')); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
try { var_dump(php_uname('s') !== ''); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), PHP_EOL; }
