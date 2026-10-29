<?php
// A goto between sibling loops is a jump into a loop even though both are at
// the same depth: only the brk_cont parent chain decides.
while (true) {
    goto x;
}
while (true) {
    x:
    echo "x\n";
}
