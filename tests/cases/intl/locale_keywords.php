<?php
foreach (["en", "en@", "en@currency=EUR;Collation=PHONEBOOK", "en@a=b;a=bad!",
          "en@ab cd=x", "en@a=bad!", "en@a=b;c=", "en@a=b;;", "en@1=x;000=y",
          "en-u-ca-gregory-nu-thai", "en_US-u-ca-gregory", "en-u-co-phonebk",
          "en@foo=" . str_repeat("x", 105)] as $locale) {
    var_dump(Locale::getKeywords($locale), intl_get_error_message());
}
