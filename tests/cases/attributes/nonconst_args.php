<?php
// non-constant attribute arguments are a compile fatal
#[\Attr(1 + 2, "a" . "b", [1, 2, "k" => "v"], Attribute::TARGET_CLASS)]
class C { }
echo "const exprs ok\n";
