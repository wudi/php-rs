<?php
foreach (["en_US", "eng_US", "deu", "fil", "iw", "und_Latn", "und.US", "root", "ROOT_US",
          "i-klingon", "x-example", "X_example", "en\0US", "\0en", "abcdefghijk", "abcdefghijkl"] as $locale) {
    try {
        var_dump(Locale::getPrimaryLanguage($locale), intl_get_error_code());
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        new IntlListFormatter($locale);
        echo "accepted\n";
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
