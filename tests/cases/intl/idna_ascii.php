<?php
// requires: intl

foreach (['Example.COM.', 'a..B', '-X-', 'ab--xy', "X\0Y", str_repeat('A', 64),
    str_repeat('A', 254), str_repeat('A', 255), str_repeat('A', 1008)] as $name) {
    foreach (['idn_to_ascii', 'idn_to_utf8'] as $convert) {
        foreach ([IDNA_DEFAULT, IDNA_USE_STD3_RULES] as $options) {
            $result = $convert($name, $options, INTL_IDNA_VARIANT_UTS46, $info);
            echo json_encode([$result, $info, intl_get_error_code()]), "\n";
        }
    }
}
