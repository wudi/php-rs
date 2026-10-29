<?php
// 'goto' into loop or switch statement is disallowed (zend_resolve_goto_label).
goto inside;
while (true) {
    inside:
    echo "x\n";
}
