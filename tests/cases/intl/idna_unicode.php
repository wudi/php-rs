<?php
// requires: intl

foreach ([
    'ẞ.de', 'ς.de', '例え。テスト', 'xn--zca.de', 'xn--a-', 'xn--!',
    "a.\u{200d}", "é.\u{200d}", "a\u{200c}b", "क्\u{200d}ष",
    "aא", "א.1", "a·b", "l·l", "٠۰", "a・b", "カ・ナ",
    "\u{0301}a", "\u{e000}", "\xff.de", str_repeat('é', 1001),
] as $domain) {
    foreach (['idn_to_ascii', 'idn_to_utf8'] as $convert) {
        foreach ([0, 2, 4, 8, 16, 32, 64, 126] as $options) {
            $value = $convert($domain, $options, INTL_IDNA_VARIANT_UTS46, $info);
            echo json_encode([$value, $info, intl_get_error_code()]), "\n";
        }
    }
}
