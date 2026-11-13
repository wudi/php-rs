<?php
foreach ([
    '', 'ICUDATA', 'ICUDATA-brkitr', 'ICUDATA-coll', 'ICUDATA-curr',
    'ICUDATA-lang', 'ICUDATA-rbnf', 'ICUDATA-region', 'ICUDATA-unit',
    'ICUDATA-zone', 'ICUDATA-default', 'ICUDATA-', 'ICUDATA-translit',
    "\0", "ICUDATA\0ignored",
] as $package) {
    foreach (['resourcebundle_locales', 'ResourceBundle::getLocales'] as $getLocales) {
        $locales = $getLocales($package);
        var_dump($locales === false ? false : [count($locales), hash('sha256', implode("\n", $locales))]);
        var_dump(intl_get_error_code());
    }
}
