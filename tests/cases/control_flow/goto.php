<?php
for ($i = 0; $i < 5; $i++) {
    if ($i == 2) goto end;
    echo $i;
}
end:
echo "done\n";
