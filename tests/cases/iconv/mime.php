<?php
// RFC 2047 MIME header encode and decode
$prefs = [
    'scheme' => 'Q',
    'input-charset' => 'UTF-8',
    'output-charset' => 'UTF-8',
    'line-length' => 76,
    'line-break-chars' => "\r\n",
];
echo iconv_mime_encode('Subject', "Pr\xC3\xBCfung", $prefs), "\n";
echo iconv_mime_encode('Subject', 'plain ascii', ['scheme' => 'B']), "\n";

var_dump(iconv_mime_decode('=?UTF-8?B?UHJcdTAwZmN1bmc=?='));
var_dump(iconv_mime_decode('Subject: =?UTF-8?Q?Pr=C3=BCfung?='));
var_dump(iconv_mime_decode('=?utf-8?Q?one?= =?utf-8?Q?two?='));
var_dump(iconv_mime_decode('=?utf-8?Q?one?=') . '');
var_dump(iconv_mime_decode('=?nope?Q?x?=', ICONV_MIME_DECODE_CONTINUE_ON_ERROR));
var_dump(iconv_mime_decode('=?utf-8?Q?x', 0));

$h = "From: =?UTF-8?B?PGZvb0BleGFtcGxlLmNvbT4=?=\r\nSubject: hi\r\nSubject: there\r\n";
var_dump(iconv_mime_decode_headers($h));
