<?php
// The arguments fit in the frameless call but the expanded result does not
// fit in the request budget. Preserve the allocation size and caller trace.
ini_set('memory_limit', '16M');
echo strlen(str_replace('a', str_repeat('b', 640), str_repeat('a', 48000)));
