<?php
foreach (["A", "α", "九", "\u{11DE0}", 0xD800, 0x10FFFF, -1] as $cp) {
    foreach ([0, 1, 31, 75, 76, 0x1001, 0x1005, 0x100A, 0x101A, 0x2000, 0x7000, 0x100000000, -1] as $id) {
        var_dump(IntlChar::hasBinaryProperty($cp, $id), IntlChar::getIntPropertyValue($cp, $id));
    }
}
