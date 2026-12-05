# Use IMAP and POP3 with php-rs

The built-in IMAP extension targets PHP's `ext-imap` (PECL `imap` 1.0.3). It is
implemented in pure Rust on top of the engine's TCP and OpenSSL TLS stack, with
no external `libc-client` dependency. It provides `IMAP\Connection`, IMAP4rev1
(plain, STARTTLS, and IMAPS), POP3 (plain, STLS, and POP3S), Quota and ACL
extensions, and the offline RFC 822, MIME, Modified UTF-7, and message
composition helpers.

## Enable the extension

To enable IMAP in a source build, install the [build dependencies](build.md)
and build `php-cli` with the `ext-imap` Cargo feature from the repository root.

```sh
cargo build --release --locked -p php-cli --features ext-imap
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri imap
```

## Connect to an IMAP or POP3 mailbox

Mailbox strings follow the standard `{host[:port][/flags]}mailbox` syntax:

- Protocols: `/imap` (default, port 143 / 993), `/pop3` (port 110 / 995)
- Transport security: `/ssl` (implicit TLS), `/tls` (require STARTTLS/STLS),
  `/notls` (plaintext), `/validate-cert` (default), `/novalidate-cert`
- Access and authentication: `/readonly`, `/anonymous`, `/secure`, `/debug`,
  `/user=...`, `/authuser=...`

Authentication negotiates `CRAM-MD5`, `PLAIN`, `ANONYMOUS` (with
`OP_ANONYMOUS`), or `LOGIN`. Pass `['DISABLE_AUTHENTICATOR' => ...]` in
`imap_open()`'s `$options` parameter to disable specific mechanisms.

Save this script as `mailbox.php` to connect over IMAPS, inspect recent
messages, and decode MIME headers and attachments.

```php
<?php
$host = getenv('IMAP_HOST') ?: '127.0.0.1';
$port = getenv('IMAP_PORT') ?: '993';
$user = getenv('IMAP_USER') ?: 'alice';
$pass = getenv('IMAP_PASS') ?: 'secret';

$mailbox = "{{$host}:{$port}/imap/ssl}INBOX";
$conn = imap_open($mailbox, $user, $pass, OP_READONLY);
if (!$conn) {
    throw new RuntimeException((string) imap_last_error());
}

$count = imap_num_msg($conn);
echo "Messages: {$count}\n";

if ($count > 0) {
    $header = imap_headerinfo($conn, $count);
    echo "Latest subject: ", imap_utf8($header->subject ?? ''), PHP_EOL;

    $structure = imap_fetchstructure($conn, $count);
    echo "Primary MIME type: {$structure->type}\n";
}

imap_close($conn);
```

Run `php-rs -n mailbox.php`. Add `/novalidate-cert` to the mailbox string when
connecting to a local test server with a self-signed certificate.

## Manage folders, flags, search, sort, quota, and ACL

- Folders: `imap_createmailbox()`, `imap_renamemailbox()`,
  `imap_deletemailbox()`, `imap_subscribe()`, `imap_unsubscribe()`,
  `imap_list()`, `imap_getmailboxes()`, `imap_lsub()`, `imap_getsubscribed()`,
  `imap_status()`, `imap_check()`, `imap_mailboxmsginfo()`. Use
  `imap_utf8_to_mutf7()` and `imap_mutf7_to_utf8()` for non-ASCII folder names.
- Messages: `imap_append()`, `imap_fetch_overview()`, `imap_fetchheader()`,
  `imap_bodystruct()`, `imap_fetchmime()`, `imap_body()`, `imap_fetchbody()`,
  `imap_savebody()` (file path or stream resource), `imap_uid()`, `imap_msgno()`.
- Flags and moves: `imap_setflag_full()`, `imap_clearflag_full()`,
  `imap_delete()`, `imap_undelete()`, `imap_expunge()`, `imap_mail_copy()`,
  `imap_mail_move()`, and `imap_close($conn, CL_EXPUNGE)`.
- Querying: `imap_search()`, `imap_sort()`, and `imap_thread()`.
- Server extensions: `imap_get_quota()`, `imap_get_quotaroot()`,
  `imap_set_quota()`, `imap_getacl()`, and `imap_setacl()`.

## Offline RFC 822, MIME, and encoding helpers

These functions work without an active server connection:

- Address and header parsing: `imap_rfc822_parse_adrlist()`,
  `imap_rfc822_write_address()`, `imap_rfc822_parse_headers()`
- Header and transfer encodings: `imap_mime_header_decode()`, `imap_utf8()`,
  `imap_base64()`, `imap_binary()`, `imap_qprint()`, `imap_8bit()`,
  `imap_utf7_encode()`, `imap_utf7_decode()`, `imap_utf8_to_mutf7()`,
  `imap_mutf7_to_utf8()`
- Message composition: `imap_mail_compose()` and `imap_mail()`

## Local testing

Run the Rust integration tests (offline helpers and loopback IMAP protocol):

```sh
cargo test -p php-engine --features ext-imap --test ext_imap
```

To run the PHP scenario suite in `tests/cases/imap/` against a live IMAP/POP3
server (such as Dovecot in Docker), set `PHP_RS_IMAP_HOST`,
`PHP_RS_IMAP_PORT`, `PHP_RS_IMAP_TLS_PORT`, `PHP_RS_POP3_PORT`,
`PHP_RS_IMAP_USER`, and `PHP_RS_IMAP_PASS`. See the
[IMAP test scenarios](../tests/README.md#imap-scenarios) for details.
