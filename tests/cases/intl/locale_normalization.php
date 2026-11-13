<?php
foreach (["en-latn-GBR.utf8", "en-US-u-ca-gregory-nu-thai", "de_DE.utf8@euro",
          "zh-min-nan", "hy__AREVMDA", "en@b=X;a=Y;b=Z", "en@a=b;c=",
          "en@a=bad!", "und-Latn", "en__POSIX@alpha-beta"] as $locale) {
    var_dump(Locale::canonicalize($locale), intl_get_error_message());
}
