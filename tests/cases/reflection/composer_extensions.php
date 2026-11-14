<?php
// requires: ctype iconv mbstring
foreach (['ctype', 'ICONV', 'MbString'] as $extension) {
    var_dump(extension_loaded($extension));
}
