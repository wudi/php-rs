#[cfg(feature = "ext-imap")]
#[test]
fn compose() {
    super::Case::new(
        "imap/compose.php",
        r#"<?php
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
"#,
    )
    .check(
        b"bool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-imap")]
#[test]
fn encoding() {
    super::Case::new(
        "imap/encoding.php",
        r#"<?php
// requires: imap
$sample = "Hello IMAP World!\r\nLine 2 with accents & symbols: =?test?=";
$b64 = imap_binary($sample);
var_dump(imap_base64($b64) === $sample);

$qp = imap_8bit("Price = 100\r\nTrailing space \r\nEnd");
var_dump(imap_qprint($qp) === "Price = 100\r\nTrailing space \r\nEnd");

$iso = "INBOX/Caf\xe9 & Notes";
$u7 = imap_utf7_encode($iso);
var_dump($u7);
var_dump(imap_utf7_decode($u7) === $iso);

$utf8 = "INBOX/收件箱 & Archive/日本語";
$mu7 = imap_utf8_to_mutf7($utf8);
var_dump($mu7);
var_dump(imap_mutf7_to_utf8($mu7) === $utf8);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
string(22) "INBOX/Caf&6Q- &- Notes"
bool(true)
string(38) "INBOX/&ZTZO9nux- &- Archive/&ZeVnLIqe-"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-imap")]
#[ignore = "requires a disposable, empty IMAP/POP3 mailbox; deletes mail"]
#[test]
fn imap_real_server() {
    assert_eq!(std::env::var("PHP_RS_IMAP_DISPOSABLE").as_deref(), Ok("1"));
    std::env::var("PHP_RS_IMAP_HOST").expect("isolated service fixture");
    std::env::var("PHP_RS_IMAP_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_IMAP_TLS_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_POP3_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_IMAP_USER").expect("isolated service fixture");
    std::env::var("PHP_RS_IMAP_PASS").expect("isolated service fixture");
    super::Case::new(
        "imap/imap_real_server.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"OPENED:yes
PING:yes
CREATE:ok
SUBSCRIBE:ok
LSUB_FOUND:yes
RENAME:ok
APPEND1:ok
APPEND2:ok
APPEND3:ok
NUM_MSG:3
STATUS_MSGS:3
CHECK_DRIVER:imap|NMSGS:3
INFO_NMSGS:3
H1_SUBJ:Alpha plain message
H2_SUBJ_UTF8:测试中文主题
UID_ROUNDTRIP:ok
OVERVIEW_COUNT:3
M3_TYPE:1|PARTS:2
M3_PART1:Hello multipart text
M3_PART2:ATTACHMENT-PAYLOAD-OK
SAVEBODY:ok
SAVEBODY_CONTENT:Hello multipart text
SEARCH_FLAGGED:2
SORT_COUNT:3
THREAD_NONEMPTY:yes
COPY:ok
FOLDERB_MSGS:1
AFTER_EXPUNGE:2
STARTTLS:ok
IMAPS:ok
POP3:ok
POP3_MSGS:2
POP3_H1_SUBJ:Alpha plain message
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-imap")]
#[test]
fn metadata() {
    super::Case::new(
        "imap/metadata.php",
        r#"<?php
// requires: imap
var_dump(extension_loaded('imap'));
var_dump(class_exists('IMAP\\Connection'));
$rc = new ReflectionClass('IMAP\\Connection');
var_dump($rc->isFinal());
var_dump(ini_get('imap.enable_insecure_rsh'));
var_dump(
    NIL,
    IMAP_OPENTIMEOUT,
    IMAP_READTIMEOUT,
    IMAP_WRITETIMEOUT,
    IMAP_CLOSETIMEOUT,
    OP_READONLY,
    OP_HALFOPEN,
    CL_EXPUNGE,
    FT_UID,
    FT_PEEK,
    ST_UID,
    CP_UID,
    CP_MOVE,
    SE_UID,
    SA_ALL,
    TYPETEXT,
    TYPEMULTIPART,
    ENCBASE64,
    ENCQUOTEDPRINTABLE
);
var_dump(imap_errors());
var_dump(imap_alerts());
var_dump(imap_last_error());
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
string(1) "0"

Deprecated: Constant NIL is deprecated in Standard input code on line 9
int(0)
int(1)
int(2)
int(3)
int(4)
int(2)
int(64)
int(32768)
int(1)
int(2)
int(1)
int(1)
int(2)
int(1)
int(31)
int(0)
int(1)
int(3)
int(4)
bool(false)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-imap")]
#[test]
fn rfc822() {
    super::Case::new(
        "imap/rfc822.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"string(31) "Alice Smith <alice@example.com>"
string(28) ""Doe, Bob" <bob@example.org>"
0:Alice Smith|alice|example.com
1:|localonly|fallback.test
2:Doe, Bob|bob|example.org
subject=Test RFC822
from=alice@example.com
to=bob@example.com
cc=carol@example.com
msgid=<test-1@example.com>
UTF-8:你好
UTF-8: IMAP
utf8=你好 IMAP
"#
        .as_bytes(),
        0,
    );
}
