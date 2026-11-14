<?php
// requires: intl
function showZoneIds($id) {
    $system = null;
    var_dump(IntlTimeZone::getCanonicalID($id, $system), $system,
        IntlTimeZone::getIanaID($id), IntlTimeZone::getWindowsID($id));
}
$id = 'America/Metlakatla';
showZoneIds("$id\0suffix");
IntlTimeZone::createTimeZone($id);
showZoneIds("$id\0suffix");
showZoneIds("US/Pacific\0suffix");
showZoneIds("US/Pacific\0" . str_repeat('x', 118));
var_dump(IntlTimeZone::createTimeZone("US/Pacific\0suffix")->getID());
try {
    IntlCalendar::createInstance("US/Pacific\0suffix");
} catch (IntlException $error) {
    echo $error->getMessage(), "\n";
}
showZoneIds('US:Pacific');
showZoneIds('Europe:London');
var_dump(IntlTimeZone::createTimeZone('US:Pacific')->getID());
