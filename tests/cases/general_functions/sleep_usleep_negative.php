<?php
foreach (['sleep', 'usleep'] as $f) {
    try { $f(-10); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    var_dump($f(0));
}
