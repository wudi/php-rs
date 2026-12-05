//! PHP `ext-imap` constants matching UW-IMAP `c-client` and `php_imap.c`.

use crate::extension::{ConstantDefinition, ConstantValue};

pub(super) const NIL: i64 = 0;

pub(super) const IMAP_OPENTIMEOUT: i64 = 1;
pub(super) const IMAP_READTIMEOUT: i64 = 2;
pub(super) const IMAP_WRITETIMEOUT: i64 = 3;
pub(super) const IMAP_CLOSETIMEOUT: i64 = 4;

pub(super) const OP_DEBUG: i64 = 1;
pub(super) const OP_READONLY: i64 = 2;
pub(super) const OP_ANONYMOUS: i64 = 4;
pub(super) const OP_SHORTCACHE: i64 = 8;
pub(super) const OP_SILENT: i64 = 16;
pub(super) const OP_PROTOTYPE: i64 = 32;
pub(super) const OP_HALFOPEN: i64 = 64;
pub(super) const OP_EXPUNGE: i64 = 128;
pub(super) const OP_SECURE: i64 = 256;

pub(super) const CL_EXPUNGE: i64 = 32768;

pub(super) const FT_UID: i64 = 1;
pub(super) const FT_PEEK: i64 = 2;
pub(super) const FT_NOT: i64 = 4;
pub(super) const FT_INTERNAL: i64 = 8;
pub(super) const FT_PREFETCHTEXT: i64 = 32;

pub(super) const ST_UID: i64 = 1;
pub(super) const ST_SILENT: i64 = 2;
pub(super) const ST_SET: i64 = 4;

pub(super) const CP_UID: i64 = 1;
pub(super) const CP_MOVE: i64 = 2;

pub(super) const SE_UID: i64 = 1;
pub(super) const SE_FREE: i64 = 2;
pub(super) const SE_NOPREFETCH: i64 = 4;

pub(super) const SO_FREE: i64 = 8;
pub(super) const SO_NOSERVER: i64 = 8;

pub(super) const SA_MESSAGES: i64 = 1;
pub(super) const SA_RECENT: i64 = 2;
pub(super) const SA_UNSEEN: i64 = 4;
pub(super) const SA_UIDNEXT: i64 = 8;
pub(super) const SA_UIDVALIDITY: i64 = 16;
pub(super) const SA_ALL: i64 = SA_MESSAGES | SA_RECENT | SA_UNSEEN | SA_UIDNEXT | SA_UIDVALIDITY;

pub(super) const LATT_NOINFERIORS: i64 = 1;
pub(super) const LATT_NOSELECT: i64 = 2;
pub(super) const LATT_MARKED: i64 = 4;
pub(super) const LATT_UNMARKED: i64 = 8;
pub(super) const LATT_REFERRAL: i64 = 16;
pub(super) const LATT_HASCHILDREN: i64 = 32;
pub(super) const LATT_HASNOCHILDREN: i64 = 64;

pub(super) const SORTDATE: i64 = 0;
pub(super) const SORTARRIVAL: i64 = 1;
pub(super) const SORTFROM: i64 = 2;
pub(super) const SORTSUBJECT: i64 = 3;
pub(super) const SORTTO: i64 = 4;
pub(super) const SORTCC: i64 = 5;
pub(super) const SORTSIZE: i64 = 6;

pub(super) const TYPETEXT: i64 = 0;
pub(super) const TYPEMULTIPART: i64 = 1;
pub(super) const TYPEMESSAGE: i64 = 2;
pub(super) const TYPEAPPLICATION: i64 = 3;
pub(super) const TYPEAUDIO: i64 = 4;
pub(super) const TYPEIMAGE: i64 = 5;
pub(super) const TYPEVIDEO: i64 = 6;
pub(super) const TYPEMODEL: i64 = 7;
pub(super) const TYPEOTHER: i64 = 8;

pub(super) const ENC7BIT: i64 = 0;
pub(super) const ENC8BIT: i64 = 1;
pub(super) const ENCBINARY: i64 = 2;
pub(super) const ENCBASE64: i64 = 3;
pub(super) const ENCQUOTEDPRINTABLE: i64 = 4;
pub(super) const ENCOTHER: i64 = 5;

pub(super) const IMAP_GC_ELT: i64 = 1;
pub(super) const IMAP_GC_ENV: i64 = 2;
pub(super) const IMAP_GC_TEXTS: i64 = 4;

macro_rules! int_constants {
    ($($name:ident),* $(,)?) => {
        &[$(ConstantDefinition {
            name: stringify!($name),
            value: ConstantValue::Integer($name),
        }),*]
    };
}

pub(super) const CONSTANTS: &[ConstantDefinition] = int_constants![
    NIL,
    IMAP_OPENTIMEOUT,
    IMAP_READTIMEOUT,
    IMAP_WRITETIMEOUT,
    IMAP_CLOSETIMEOUT,
    OP_DEBUG,
    OP_READONLY,
    OP_ANONYMOUS,
    OP_SHORTCACHE,
    OP_SILENT,
    OP_PROTOTYPE,
    OP_HALFOPEN,
    OP_EXPUNGE,
    OP_SECURE,
    CL_EXPUNGE,
    FT_UID,
    FT_PEEK,
    FT_NOT,
    FT_INTERNAL,
    FT_PREFETCHTEXT,
    ST_UID,
    ST_SILENT,
    ST_SET,
    CP_UID,
    CP_MOVE,
    SE_UID,
    SE_FREE,
    SE_NOPREFETCH,
    SO_FREE,
    SO_NOSERVER,
    SA_MESSAGES,
    SA_RECENT,
    SA_UNSEEN,
    SA_UIDNEXT,
    SA_UIDVALIDITY,
    SA_ALL,
    LATT_NOINFERIORS,
    LATT_NOSELECT,
    LATT_MARKED,
    LATT_UNMARKED,
    LATT_REFERRAL,
    LATT_HASCHILDREN,
    LATT_HASNOCHILDREN,
    SORTDATE,
    SORTARRIVAL,
    SORTFROM,
    SORTSUBJECT,
    SORTTO,
    SORTCC,
    SORTSIZE,
    TYPETEXT,
    TYPEMULTIPART,
    TYPEMESSAGE,
    TYPEAPPLICATION,
    TYPEAUDIO,
    TYPEIMAGE,
    TYPEVIDEO,
    TYPEMODEL,
    TYPEOTHER,
    ENC7BIT,
    ENC8BIT,
    ENCBINARY,
    ENCBASE64,
    ENCQUOTEDPRINTABLE,
    ENCOTHER,
    IMAP_GC_ELT,
    IMAP_GC_ENV,
    IMAP_GC_TEXTS,
];
