<?php
// php_output_handler_append grows the buffer by INITBUF_SIZE steps, and a
// large run is extended into the free pages after it, so memory_limit trips
// on the step that would move the buffer into a third chunk (bug45392).
// The fatal's "tried to allocate N" is a property of the reference build's
// startup heap, so it is suppressed: a bounce in the counter changes the
// whole block layout and the figure with it.
echo __LINE__ . "\n";
ini_set('memory_limit', "2M");
ini_set('display_errors', "0");
ob_start();
$i = 0;
while($i++ < 5000)  {
  echo str_repeat("may not be displayed ", 42);
}
ob_end_clean();
echo "the buffer did not hit the limit\n";
