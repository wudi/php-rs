<?php
// requires: readline
// History records use a byte-oriented escape format, including embedded newlines.
$f = tempnam(sys_get_temp_dir(), 'rl');
try {
    readline_clear_history();
    foreach (["a b", "a b", "", "a\0b", "a\\b\tc\nd\re", "\x01\x1f\x7f", "\x80\x9f", "\xc2\x80", "café 中文"] as $line) {
        readline_add_history($line);
    }
    var_dump(readline_write_history($f));
    echo file_get_contents($f);
    readline_clear_history();
    readline_add_history("first");
    var_dump(readline_read_history($f), readline_write_history($f));
    echo file_get_contents($f);
    file_put_contents($f, "plain text\n");
    var_dump(readline_read_history($f));
    file_put_contents($f, "_HiStOrY_V2_\nlast\\040line");
    readline_clear_history();
    var_dump(readline_read_history($f), readline_write_history($f));
    echo file_get_contents($f);
    var_dump(readline_info("LINE_BUFFER", "a\0b"), readline_info("line_buffer"), readline_info("end"));
    var_dump(readline_info("readline_name", "one"), readline_info("readline_name", "two"));
    var_dump(readline_info("attempted_completion_over", 42), readline_info("attempted_completion_over"));
} finally {
    unlink($f);
}
