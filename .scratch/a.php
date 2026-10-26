<?php
try { closedir(); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
