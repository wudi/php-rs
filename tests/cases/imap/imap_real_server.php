<?php
// requires: imap
$host = getenv('PHP_RS_IMAP_HOST');
if (!$host) {
    echo "SKIP: PHP_RS_IMAP_HOST not set\n";
    exit(0);
}
$imapPort = getenv('PHP_RS_IMAP_PORT') ?: '143';
$imapsPort = getenv('PHP_RS_IMAP_TLS_PORT') ?: '';
$pop3Port = getenv('PHP_RS_POP3_PORT') ?: '';
$user = getenv('PHP_RS_IMAP_USER') ?: 'testuser';
$pass = getenv('PHP_RS_IMAP_PASS') ?: 'testpass';

$base = "{{$host}:{$imapPort}/imap/notls}";
$inbox = $base . "INBOX";

// 1. Open & lifecycle
$conn = imap_open($inbox, $user, $pass);
if (!$conn) {
    echo "OPEN_FAILED: " . imap_last_error() . "\n";
    exit(1);
}
echo "OPENED:" . (imap_is_open($conn) ? 'yes' : 'no') . "\n";
echo "PING:" . (imap_ping($conn) ? 'yes' : 'no') . "\n";

// 2. Clean up any existing messages in INBOX
$n = imap_num_msg($conn);
if ($n > 0) {
    imap_delete($conn, "1:$n");
    imap_expunge($conn);
}

// 3. Create, list, subscribe, rename, delete mailbox
$folderA = $base . "TestFolderA";
$folderB = $base . "TestFolderB";
@imap_deletemailbox($conn, $folderA);
@imap_deletemailbox($conn, $folderB);
imap_errors(); // clear

echo "CREATE:" . (imap_createmailbox($conn, $folderA) ? 'ok' : 'fail') . "\n";
echo "SUBSCRIBE:" . (imap_subscribe($conn, $folderA) ? 'ok' : 'fail') . "\n";
$lsub = imap_lsub($conn, $base, "TestFolder*");
echo "LSUB_FOUND:" . (is_array($lsub) && count($lsub) >= 1 ? 'yes' : 'no') . "\n";
echo "RENAME:" . (imap_renamemailbox($conn, $folderA, $folderB) ? 'ok' : 'fail') . "\n";

// 4. Append 3 real messages (plain, UTF-8 encoded subject, multipart with attachment)
$msg1 = "From: Alice <alice@example.com>\r\n"
    . "To: Bob <bob@example.com>\r\n"
    . "Subject: Alpha plain message\r\n"
    . "Date: Mon, 01 Jan 2026 09:00:00 +0000\r\n"
    . "Message-ID: <msg-1@example.com>\r\n"
    . "\r\n"
    . "Plain text body 1\r\n";

$msg2 = "From: Charlie <charlie@example.com>\r\n"
    . "To: Bob <bob@example.com>\r\n"
    . "Subject: =?UTF-8?B?5rWL6K+V5Lit5paH5Li76aKY?=\r\n"
    . "Date: Tue, 02 Jan 2026 10:00:00 +0000\r\n"
    . "Message-ID: <msg-2@example.com>\r\n"
    . "In-Reply-To: <msg-1@example.com>\r\n"
    . "References: <msg-1@example.com>\r\n"
    . "\r\n"
    . "Reply body with UTF-8\r\n";

$msg3 = imap_mail_compose(
    [
        'from' => 'Dave <dave@example.com>',
        'to' => 'Bob <bob@example.com>',
        'subject' => 'Zeta multipart attachment',
        'date' => 'Wed, 03 Jan 2026 11:00:00 +0000',
        'message_id' => '<msg-3@example.com>',
    ],
    [
        ['type' => TYPEMULTIPART, 'subtype' => 'mixed'],
        [
            'type' => TYPETEXT,
            'subtype' => 'plain',
            'charset' => 'utf-8',
            'contents.data' => "Hello multipart text\r\n",
        ],
        [
            'type' => TYPEAPPLICATION,
            'subtype' => 'octet-stream',
            'encoding' => ENCBASE64,
            'disposition.type' => 'attachment',
            'disposition' => ['filename' => 'hello.txt'],
            'contents.data' => base64_encode("ATTACHMENT-PAYLOAD-OK"),
        ],
    ]
);

echo "APPEND1:" . (imap_append($conn, $inbox, $msg1, "\\Seen") ? 'ok' : 'fail') . "\n";
echo "APPEND2:" . (imap_append($conn, $inbox, $msg2) ? 'ok' : 'fail') . "\n";
echo "APPEND3:" . (imap_append($conn, $inbox, $msg3) ? 'ok' : 'fail') . "\n";

// Reopen to refresh state
imap_reopen($conn, $inbox);
echo "NUM_MSG:" . imap_num_msg($conn) . "\n";

// 5. Status, check, mailboxmsginfo
$st = imap_status($conn, $inbox, SA_ALL);
echo "STATUS_MSGS:" . $st->messages . "\n";
$chk = imap_check($conn);
echo "CHECK_DRIVER:" . $chk->Driver . "|NMSGS:" . $chk->Nmsgs . "\n";
$info = imap_mailboxmsginfo($conn);
echo "INFO_NMSGS:" . $info->Nmsgs . "\n";

// 6. Headerinfo, overview, UID/msgno
$h1 = imap_headerinfo($conn, 1);
echo "H1_SUBJ:" . trim($h1->subject) . "\n";
$h2 = imap_headerinfo($conn, 2);
echo "H2_SUBJ_UTF8:" . imap_utf8($h2->subject) . "\n";

$uid2 = imap_uid($conn, 2);
echo "UID_ROUNDTRIP:" . (imap_msgno($conn, $uid2) === 2 ? 'ok' : 'fail') . "\n";

$ov = imap_fetch_overview($conn, "1:3");
echo "OVERVIEW_COUNT:" . count($ov) . "\n";

// 7. Fetchstructure & fetchbody on multipart message 3
$struct = imap_fetchstructure($conn, 3);
echo "M3_TYPE:" . $struct->type . "|PARTS:" . count($struct->parts) . "\n";
$part1 = trim(imap_fetchbody($conn, 3, "1", FT_PEEK));
$part2 = imap_base64(imap_fetchbody($conn, 3, "2", FT_PEEK));
echo "M3_PART1:" . $part1 . "\n";
echo "M3_PART2:" . $part2 . "\n";

// 8. Savebody to php://temp stream
$fp = fopen('php://temp', 'r+');
echo "SAVEBODY:" . (imap_savebody($conn, $fp, 3, "1", FT_PEEK) ? 'ok' : 'fail') . "\n";
rewind($fp);
echo "SAVEBODY_CONTENT:" . trim(stream_get_contents($fp)) . "\n";
fclose($fp);

// 9. Flags, search, sort, thread
imap_setflag_full($conn, "2", "\\Flagged");
$flagged = imap_search($conn, "FLAGGED");
echo "SEARCH_FLAGGED:" . (is_array($flagged) ? implode(',', $flagged) : 'none') . "\n";

$sorted = imap_sort($conn, SORTSUBJECT, false);
echo "SORT_COUNT:" . (is_array($sorted) ? count($sorted) : 0) . "\n";

$thread = imap_thread($conn);
echo "THREAD_NONEMPTY:" . (is_array($thread) && count($thread) > 0 ? 'yes' : 'no') . "\n";

// 10. Copy & move to TestFolderB
echo "COPY:" . (imap_mail_copy($conn, "1", "TestFolderB") ? 'ok' : 'fail') . "\n";
$stB = imap_status($conn, $folderB, SA_MESSAGES);
echo "FOLDERB_MSGS:" . $stB->messages . "\n";

// 11. Delete, undelete, expunge
imap_delete($conn, "3");
imap_undelete($conn, "3");
imap_delete($conn, "3");
imap_expunge($conn);
imap_reopen($conn, $inbox);
echo "AFTER_EXPUNGE:" . imap_num_msg($conn) . "\n";

// Cleanup folderB
imap_unsubscribe($conn, $folderB);
imap_deletemailbox($conn, $folderB);
imap_close($conn);

// 12. STARTTLS over plain IMAP port
$starttlsConn = imap_open("{{$host}:{$imapPort}/imap/tls/novalidate-cert}INBOX", $user, $pass);
echo "STARTTLS:" . ($starttlsConn && imap_is_open($starttlsConn) ? 'ok' : 'fail') . "\n";
if ($starttlsConn) {
    imap_close($starttlsConn);
}

// 13. IMAPS (implicit TLS) if configured
if ($imapsPort !== '') {
    $tlsConn = imap_open("{{$host}:{$imapsPort}/imap/ssl/novalidate-cert}INBOX", $user, $pass);
    echo "IMAPS:" . ($tlsConn && imap_is_open($tlsConn) ? 'ok' : 'fail') . "\n";
    if ($tlsConn) {
        imap_close($tlsConn);
    }
}

// 14. POP3 if configured
if ($pop3Port !== '') {
    $popConn = imap_open("{{$host}:{$pop3Port}/pop3/notls}INBOX", $user, $pass);
    echo "POP3:" . ($popConn && imap_is_open($popConn) ? 'ok' : 'fail') . "\n";
    if ($popConn) {
        echo "POP3_MSGS:" . imap_num_msg($popConn) . "\n";
        $ph1 = imap_headerinfo($popConn, 1);
        echo "POP3_H1_SUBJ:" . trim($ph1->subject) . "\n";
        imap_close($popConn);
    }
}
