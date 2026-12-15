<?php
// emit_assign_znode: $GLOBALS cannot be a foreach target.
foreach ([1] as $GLOBALS) {}
