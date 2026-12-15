<?php
// 'goto' into loop or switch statement is disallowed (resolve_goto_label).
goto inside;
while (true) {
    inside:
    echo "x\n";
}
