<?php
foreach (["en-US", "he", "iw", "ar-Latn", "en-Arab", "en-Gara", "en-Rohg",
          "pa-PK", "pa-IN", "und-IL", "und-US", "ar-Latn0", "omy", "omy-Latn", "wlo", "wlo-Arab", "not-a-locale"] as $locale) {
    var_dump(Locale::isRightToLeft($locale));
}
