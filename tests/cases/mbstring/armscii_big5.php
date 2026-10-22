<?php
// requires: mbstring
// ARMSCII-8 has its own table for 0x28..0x2F and an 0xFFFF hole in the reverse
// table; Big5 and CP950 use the libmbfl tables rather than encoding_rs' superset
echo bin2hex(mb_convert_encoding("\x28\x29\x2A\x2B\x2C\x2D\x2E\x2F", 'UTF-8', 'ArmSCII-8')), "\n";
echo bin2hex(mb_convert_encoding("\xA5\xA4\xAB\xAC\xA9", 'ArmSCII-8', 'UTF-8')), "\n";
foreach ([0x2015, 0x00A7, 0x0080, 0x0531, 0xFB13, 0x2E29] as $cp) {
    echo dechex($cp), ' ', bin2hex(mb_convert_encoding(pack('N', $cp), 'ArmSCII-8', 'UCS-4BE')), "\n";
}
foreach (['Big5', 'CP950'] as $enc) {
    foreach ([0x4E00, 0x30AB, 0x6C49, 0x20AC, 0xE000, 0xF848, 0xFE68, 0xFF0F, 0x0020] as $cp) {
        echo $enc, ' ', dechex($cp), ' ', bin2hex(mb_convert_encoding(pack('N', $cp), $enc, 'UCS-4BE')), "\n";
    }
    echo $enc, ' ', bin2hex(mb_convert_encoding("\xA4\x40\xA1\x40\xC7\x43\xF9\xD6", 'UTF-8', $enc)), "\n";
    echo $enc, ' ', mb_check_encoding("\xA4\x40", $enc) ? 'y' : 'n', "\n";
}
