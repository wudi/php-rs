<?php
// requires: imap
var_dump(imap_rfc822_write_address('alice', 'example.com', 'Alice Smith'));
var_dump(imap_rfc822_write_address('bob', 'example.org', 'Doe, Bob'));

$list = imap_rfc822_parse_adrlist(
    'Alice Smith <alice@example.com>, localonly, "Doe, Bob" <bob@example.org>',
    'fallback.test'
);
foreach ($list as $i => $addr) {
    echo "$i:", ($addr->personal ?? ''), '|', $addr->mailbox, '|', ($addr->host ?? ''), "\n";
}

$raw = "From: Alice <alice@example.com>\r\n"
    . "To: Bob <bob@example.com>\r\n"
    . "Cc: Carol <carol@example.com>\r\n"
    . "Subject: Test RFC822\r\n"
    . "Date: Mon, 01 Jan 2026 12:00:00 +0000\r\n"
    . "Message-ID: <test-1@example.com>\r\n\r\n";
$hdr = imap_rfc822_parse_headers($raw);
echo "subject=", $hdr->subject, "\n";
echo "from=", $hdr->from[0]->mailbox, "@", $hdr->from[0]->host, "\n";
echo "to=", $hdr->to[0]->mailbox, "@", $hdr->to[0]->host, "\n";
echo "cc=", $hdr->cc[0]->mailbox, "@", $hdr->cc[0]->host, "\n";
echo "msgid=", $hdr->message_id, "\n";

$parts = imap_mime_header_decode('=?UTF-8?B?5L2g5aW9?= =?UTF-8?Q?_IMAP?=');
foreach ($parts as $p) {
    echo $p->charset, ':', $p->text, "\n";
}
echo "utf8=", imap_utf8('=?UTF-8?B?5L2g5aW9?= =?UTF-8?Q?_IMAP?='), "\n";
