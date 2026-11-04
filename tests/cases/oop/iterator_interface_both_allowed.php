<?php
// an interface may extend both: the conflict check only runs for classes
interface I extends Iterator, IteratorAggregate {}
echo "ok\n";
