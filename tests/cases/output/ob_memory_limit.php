<?php
// php_output_handler_append grows the buffer by INITBUF_SIZE steps, and a
// large run is extended into the free pages after it, so memory_limit trips
// on the step that would move the buffer into a third chunk (bug45392).
echo __LINE__ . "\n";
ini_set('memory_limit', "2M");
ob_start();
$i = 0;
while($i++ < 5000)  {
  echo str_repeat("may not be displayed ", 42);
}
ob_end_clean();
