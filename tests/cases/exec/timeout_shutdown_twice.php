<?php
// max_execution_time + hard_timeout: the shutdown function still runs after
// the fatal, under the timer the handler re-armed, so a loop there expires
// again and prints the message a second time (tests/lang/045.phpt). The
// second message points at the shutdown function's own line.
set_time_limit(1);
register_shutdown_function(function () {
    echo "in shutdown\n";
    while (true);
});
while (true);
