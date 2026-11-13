<?php
foreach (["und", "und-Arab", "und-Zzzz-ZZ", "und-Latn-AZ", "und-GB", "iw",
          "cmn-Hant-TW", "cmn-CN", "sh-Zzzz-ZZ", "sr-CS", "en-XXX", "en_US_POSIX",
          "en-US-u-ca-hebrew", "x-example", "omy", "wlo", "en@a="] as $locale) {
    var_dump(Locale::addLikelySubtags($locale), intl_get_error_code(),
             Locale::minimizeSubtags($locale), intl_get_error_code(), Locale::isRightToLeft($locale));
}
