<?php
// zend_emit_assign_ref_znode: $GLOBALS cannot be a by-ref foreach target.
foreach ([1] as &$GLOBALS) {}
