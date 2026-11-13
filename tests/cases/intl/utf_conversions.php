<?php
foreach (["", "é", "😀", "a\0b", "\xFF", "\xE2\x82", "\xED\xA0\x80"] as $text) {
    $cases = [
        fn() => MessageFormatter::formatMessage("en", "{0}", [$text]),
        fn() => Transliterator::create("Any-Lower")->transliterate($text),
        fn() => IntlTimeZone::createTimeZone($text)?->getID(),
        fn() => (new IntlDatePatternGenerator("en"))->getBestPattern($text),
    ];
    foreach ($cases as $case) {
        try {
            var_dump($case(), intl_get_error_code());
        } catch (Throwable $error) {
            var_dump(get_class($error), $error->getMessage(), intl_get_error_code());
        }
    }
}
