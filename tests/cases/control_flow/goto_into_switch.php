<?php
// The same rule for a switch, and for the sibling-loop form where the goto's
// depth and the label's depth are equal but the loops differ.
goto inside;
switch (1) {
    case 1:
        inside:
        echo "x\n";
}
