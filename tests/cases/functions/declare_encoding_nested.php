<?php
// the grammar action warns for a nested declare(encoding=...) too, and the
// compile-time first-statement check then rejects it
function foo() {
    declare(encoding="UTF-8");
}
