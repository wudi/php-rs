<?php
function showLocaleState() {
    var_dump(Locale::getDefault(), ini_get("intl.default_locale"),
             (new IntlListFormatter("la"))->format(["a", "b", "c"]));
}
showLocaleState();
var_dump(Locale::setDefault("de-DE"));
showLocaleState();
var_dump(Locale::setDefault(""));
showLocaleState();
var_dump(ini_set("intl.default_locale", "ar"));
showLocaleState();
ini_restore("intl.default_locale");
showLocaleState();
