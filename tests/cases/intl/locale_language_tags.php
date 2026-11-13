<?php
foreach ([
    'de-DE-u-co-phonebk-ca-gregory',
    'en-US-u-nu-latn-ca-islamicc-tz-usnyc',
    'en-US-u-ca-gregory-ca-buddhist',
    'en-US-u-foo-bar-foo',
    'en-US-u-kn-true',
    'en-US-u-va-posix',
    'en-abcde-u-va-posix',
    'en-US-u-ca-',
    'en-US-t-en-GB-h0-hybrid-x-private',
    'en-US-abcde-abcde-u-ca',
    'en-x-LVARIANT-foo',
    'en-x-lvariantfoo-foo',
    'i-default',
    'zh-min-u-ca-chinese',
    'zh-cmn-Hant-TW-u-nu-hanidec',
    'ja-Latn-hepburn-heploc-u-ca-japanese',
    'en-US-a-aa-a-bb-x-private',
    'und-u-ca-hebrew',
] as $tag) {
    var_dump(Locale::canonicalize($tag), Locale::getKeywords($tag), intl_get_error_code());
}
