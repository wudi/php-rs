<?php
// requires: imap
$env = [
    'from' => 'alice@example.com',
    'to' => 'bob@example.com',
    'subject' => 'Compose Scenario',
];
$bodies = [
    ['type' => TYPEMULTIPART, 'subtype' => 'mixed'],
    [
        'type' => TYPETEXT,
        'subtype' => 'plain',
        'charset' => 'utf-8',
        'contents.data' => "Hello from php-rs!\r\n",
    ],
    [
        'type' => TYPEAPPLICATION,
        'subtype' => 'octet-stream',
        'encoding' => ENCBASE64,
        'disposition.type' => 'attachment',
        'disposition' => ['filename' => 'report.txt'],
        'contents.data' => base64_encode("Report content 12345"),
    ],
];
$composed = imap_mail_compose($env, $bodies);
var_dump(is_string($composed));
var_dump(str_contains($composed, "From: alice@example.com\r\n"));
var_dump(str_contains($composed, "To: bob@example.com\r\n"));
var_dump(str_contains($composed, "Subject: Compose Scenario\r\n"));
var_dump(str_contains($composed, "MIME-Version: 1.0\r\n"));
var_dump(str_contains($composed, "Hello from php-rs!"));
var_dump(str_contains($composed, base64_encode("Report content 12345")));
