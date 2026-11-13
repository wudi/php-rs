<?php
foreach (["he", "iw", "es", "tl", "gsw", "jgo", "dz", "ccp"] as $locale) {
    foreach ([IntlListFormatter::TYPE_AND, IntlListFormatter::TYPE_OR, IntlListFormatter::TYPE_UNITS] as $type) {
        $f = new IntlListFormatter($locale, $type);
        foreach ([["a", "b"], ["a", "iglesia"], ["one", "two", "three", "four"],
                  ["א", "בית"], ["a ו‑", "b ו‑"], ["a\x00b", "c"], ["a", "\xe2\x82"]] as $items) {
            var_dump($f->format($items), $f->getErrorMessage());
        }
    }
}
