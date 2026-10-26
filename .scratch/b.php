<?php
foreach (["", "/nonexistent"] as $p) {
  foreach (["opendir","dir","scandir"] as $f) {
    try { var_dump($f($p)); } catch (Throwable $e) { echo get_class($e),": ",$e->getMessage(),"\n"; }
  }
}
