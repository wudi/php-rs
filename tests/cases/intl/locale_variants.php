<?php
foreach (["en_US_POSIX", "en-Latn-US-posix-revised", "sl-rozaj-biske-1994",
          "de__1901", "en-US-u-va-posix", "en-US-POSIX-u-ca-gregory-va-posix",
          "en-US-x-private", "en_US_-u-va-posix", "en_US_POSIX__REVISED", "en_US_POSIX-", "i-klingon"] as $locale) {
    var_dump(Locale::getAllVariants($locale), Locale::parseLocale($locale));
}
