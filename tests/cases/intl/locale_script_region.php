<?php
foreach (["zh_hant_twn", "en-Latn-USA", "sr-Cyrl-SRB", "es-419", "und-Latn-GBR",
          "root", "root-Latn-DEU", "i-klingon", "x-example-Latn-GBR", "en-AB12_US",
          "en-Latn-XY", "en-Hant-XYZ", "en_US.UTF-8", "en-AB-é"] as $locale) {
    var_dump(Locale::getScript($locale), Locale::getRegion($locale), Locale::parseLocale($locale));
}
var_dump(Locale::getScript("root-ABABé@BBBé"), Locale::getRegion("root-ABABé@BBBé"));
