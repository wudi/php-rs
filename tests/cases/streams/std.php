<?php
echo "A";
fwrite(STDOUT, "B");
echo "C\n";
var_dump(get_resource_type(STDIN), get_resource_type(STDOUT), get_resource_type(STDERR));
var_dump(fwrite(STDERR, "E"));
var_dump(fwrite(STDOUT, "F"));

