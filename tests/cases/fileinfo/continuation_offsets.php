<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-rule-offset');
try {
    foreach ([
        ['byte =1', "\x01MARK"],
        ['beshort =1', "\0\x01MARK"],
        ['lelong =1', "\x01\0\0\0MARK"],
        ['lequad =1', pack('P', 1) . 'MARK'],
        ['string/b ABC', "ABCMARK\0x"],
        ['pstring ABC', "\x03ABCMARK"],
        ['search/8/b ABC', "\0xABCMARK"],
        ['search/8/sb ABC', "\0xABCMARK"],
        ['regex/8/b ABC', "\0xABCMARK"],
        ['regex/8/sb ABC', "\0xABCMARK"],
        ['regex/5/b ABC', "\0xABCMARK"],
        ['regex/4/b ABC', "\0xABCMARK"],
        ['regex/12/bc (AB)(C)', "\0xabcMARK"],
        ['regex/12/sbc (AB)(C)', "\0xabcMARK"],
        ['regex/12/b (?=ABC)', "\0xABCMARK"],
        ['regex/12/b !ABC', "\0xDEFMARK"],
        ['regex/9/b ^ABC$', "\0x\r\nABC\nMARK"],
        ["der int1=x", "\x02\x01\x2aMARK"],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule root\n>&0 string MARK next\n>&0 string ABC start\n");
        var_dump((new finfo(FILEINFO_NONE, $magic))->buffer($sample));
    }
} finally {
    unlink($magic);
}
