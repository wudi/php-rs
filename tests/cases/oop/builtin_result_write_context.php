<?php
// zend_get_call_op: an internal call's result is a TMP, not writable.
strlen("foo")[0] = 1;
