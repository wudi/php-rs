<?php
// `b<<<` / `B<<<` are binary heredocs, not a number followed by `<<<`
$s = b<<<END
hello
END;
var_dump($s);
var_dump(B<<<END
world
END);
$n = b<<<'END'
raw $x
END;
var_dump($n);
