<?php
// requires: mbstring
echo mb_strlen("héllo"), "|", mb_strlen("héllo", "UTF-8"), "|", mb_strlen("hello"), "\n";
echo mb_strtoupper("héllo"), "|", mb_strtolower("HÉLLO"), "\n";
echo mb_substr("héllo", 1, 3), "|", strlen("héllo"), "\n";
