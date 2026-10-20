<?php
foreach (['exec', 'system', 'passthru', 'shell_exec'] as $f) {
    try { $f(""); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    try { $f("a\x00b"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
foreach (['escapeshellarg', 'escapeshellcmd'] as $f) {
    try { $f("a\x00b"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
