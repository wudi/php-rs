<?php
// %f/%g take LC_NUMERIC's decimal point, %F/%e/%h never do (formatted_print.c:267)
setlocale(LC_ALL, 'C');
var_dump(sprintf('%.2f', 3.14), sprintf('%.2F', 3.14), sprintf('%g', 3.14));
var_dump(nl_langinfo(RADIXCHAR));
if (setlocale(LC_ALL, 'de_DE.UTF-8')) {
    var_dump(sprintf('%.2f', 3.14), sprintf('%.2F', 3.14), sprintf('%g', 3.14));
    setlocale(LC_ALL, 'C');
}
var_dump(setlocale(LC_ALL, str_repeat('A', 255)));
