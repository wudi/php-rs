<?php
// requires: tidy
// Empty filename must ValueError before include_path resolve (USE_PATH).
try {
    tidy_repair_file('', null, null, true);
    echo "no throw\n";
} catch (ValueError $e) {
    echo $e->getMessage(), PHP_EOL;
}
try {
    tidy_repair_file('', '', '', '');
    echo "no throw\n";
} catch (ValueError $e) {
    echo $e->getMessage(), PHP_EOL;
}
?>
