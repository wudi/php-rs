<?php
// requires: intl
putenv('TZ=UTC');
IntlCalendar::createInstance('Europe/Paris');
putenv('TZ=Asia/Tokyo');
var_dump(IntlTimeZone::createDefault()->getID());
