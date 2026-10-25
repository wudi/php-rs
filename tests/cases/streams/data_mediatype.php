<?php
// memory.c:693: a second "mediatype" parameter never overwrites the first, so
// the real media type cannot be forged from the query part.
$f = fopen('data:text/plain;z=y;mediatype=wut?,abc', 'r');
$m = stream_get_meta_data($f);
var_dump($m['mediatype'], $m['z'], $m['wrapper_type']);
