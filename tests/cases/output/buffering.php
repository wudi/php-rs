<?php
echo "before ";
ob_start();
echo "buffered";
$x = ob_get_contents();
ob_end_clean();
echo "|$x| level=", ob_get_level(), "\n";
ob_start();
echo "chunk1";
ob_start();
echo " chunk2";
$inner = ob_get_clean();
$outer = ob_get_clean();
echo "$outer+$inner\n";
echo "print: ";
print("p");
echo "\n";
