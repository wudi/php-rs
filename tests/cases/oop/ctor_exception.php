<?php
class E { public function __construct() { throw new RuntimeException("boom"); } }
try { new E(); } catch (RuntimeException $e) { echo "caught: ", $e->getMessage(), "\n"; }
