//! zip-based phars (`ext/phar/zip.c`, `ext/phar/pharzip.h`).
//!
//! The container is parsed and written here rather than through libzip: phar
//! stores its signature, alias and metadata in fixed places in the zip
//! (`.phar/signature.bin`, `.phar/alias.txt`, the EOCD comment) and hashes
//! them in a specific order, which libzip's writer does not reproduce.
//! DEFLATE/bzip2 payloads still come from libz/libbz2.

use std::cell::RefCell;
use std::rc::Rc;

use super::{
    Archive, Entry, PHAR_ENT_COMPRESSED_BZ2, PHAR_ENT_COMPRESSED_GZ, PHAR_ENT_COMPRESSION_MASK,
    PHAR_ENT_PERM_DEF_DIR, PHAR_ENT_PERM_DEF_FILE, PHAR_ENT_PERM_MASK, PHAR_SIG_SHA256,
    compression, create_signature, entry_content, get32, put32, signature_hex,
};
use crate::vm::Vm;

const LOCAL_SIG: &[u8; 4] = b"PK\x03\x04";
const CENTRAL_SIG: &[u8; 4] = b"PK\x01\x02";
const EOCD_SIG: &[u8; 4] = b"PK\x05\x06";

const COMP_NONE: u16 = 0;
const COMP_DEFLATE: u16 = 8;
const COMP_BZIP2: u16 = 12;

fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// `phar_zip_d2u_time`: the DOS timestamp as a unix time.
fn d2u_time(dtime: u16, ddate: u16) -> u32 {
    let year = ((ddate >> 9) & 127) as i32 + 1980;
    let mon = ((ddate >> 5) & 15) as i32;
    let day = (ddate & 31) as i32;
    let hour = ((dtime >> 11) & 31) as i32;
    let min = ((dtime >> 5) & 63) as i32;
    let sec = ((dtime << 1) & 62) as i32;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = mon - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = min;
    tm.tm_sec = sec;
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    if t < 0 { 0 } else { t as u32 }
}

/// `phar_zip_u2d_time`: `(dtime, ddate)` for a unix time.
fn u2d_time(time: u32) -> (u16, u16) {
    let t = time as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    if tm.tm_year >= 80 {
        let ddate =
            (((tm.tm_year + 1900 - 1980) << 9) + ((tm.tm_mon + 1) << 5) + tm.tm_mday) as u16;
        let dtime = ((tm.tm_hour << 11) + (tm.tm_min << 5) + (tm.tm_sec >> 1)) as u16;
        (dtime, ddate)
    } else {
        (0, (1 << 5) + 1)
    }
}

/// `phar_find_eocd`.
fn find_eocd(all: &[u8]) -> Option<usize> {
    let mut end = all.len();
    while end >= 22 {
        let limit = end - 4;
        let mut found = None;
        let mut i = limit;
        while i > 0 {
            i -= 1;
            if i + 4 <= all.len() && &all[i..i + 4] == EOCD_SIG {
                found = Some(i);
                break;
            }
        }
        let pos = found?;
        let comment_len = get16(all, pos + 20) as usize;
        if pos + 22 + comment_len == all.len() {
            return Some(pos);
        }
        end = pos;
    }
    None
}

/// `phar_parse_zipfile`.
pub fn parse_zipfile(
    all: &[u8],
    fname: &[u8],
    alias: Option<&[u8]>,
    capabilities: super::Capabilities,
) -> Result<Archive, String> {
    let prefix = |m: &str| {
        format!(
            "phar error: {m} in zip-based phar \"{}\"",
            String::from_utf8_lossy(fname)
        )
    };
    let Some(eocd) = find_eocd(all) else {
        return Err(prefix("end of central directory not found"));
    };
    if get16(all, eocd + 4) != 0 || get16(all, eocd + 6) != 0 {
        return Err(prefix(
            "split archives spanning multiple zips cannot be processed",
        ));
    }
    let counthere = get16(all, eocd + 8);
    let count = get16(all, eocd + 10);
    if counthere != count {
        return Err(prefix(
            "corrupt zip archive, conflicting file count in end of central directory record",
        ));
    }
    let cdir_size = get32(all, eocd + 12) as usize;
    let cdir_offset = get32(all, eocd + 16) as usize;
    let comment_len = get16(all, eocd + 20) as usize;
    let mut a = Archive::new(fname.to_vec());
    a.is_zip = true;
    a.ext_len = super::ext_len_of(fname);
    if comment_len != 0 {
        let meta = &all[eocd + 22..];
        if meta.len() != comment_len {
            return Err(prefix("corrupt zip archive, zip file comment truncated"));
        }
        a.metadata = Some(crate::zval::ZStr::from_slice(meta));
    }
    let _ = cdir_size;
    let mut actual_alias: Option<Vec<u8>> = None;
    let mut sig_flags = 0u32;
    let mut signature: Option<Vec<u8>> = None;
    let mut p = cdir_offset;
    for i in 0..count {
        if p + 46 > all.len() {
            return Err(prefix("unable to read central directory entry, truncated"));
        }
        if &all[p..p + 4] != CENTRAL_SIG {
            return Err(prefix(
                "corrupted central directory entry, no magic signature",
            ));
        }
        let flags16 = get16(all, p + 8);
        let method = get16(all, p + 10);
        let dtime = get16(all, p + 12);
        let ddate = get16(all, p + 14);
        let crc32 = get32(all, p + 16);
        let compsize = get32(all, p + 20);
        let uncompsize = get32(all, p + 24);
        let name_len = get16(all, p + 28) as usize;
        let extra_len = get16(all, p + 30) as usize;
        let comment_len = get16(all, p + 32) as usize;
        let header_offset = get32(all, p + 42) as usize;
        let name_start = p + 46;
        if name_start + name_len > all.len() {
            return Err(prefix(
                "unable to read in filename from central directory, truncated",
            ));
        }
        if flags16 & 0x0001 != 0 {
            return Err(prefix("Cannot process encrypted zip files"));
        }
        if name_len == 0 {
            return Err(prefix(
                "Cannot process zips created from stdin (zero-length filename)",
            ));
        }
        let raw_name = &all[name_start..name_start + name_len];
        let is_dir = raw_name.ends_with(b"/");
        let name = if is_dir {
            // a directory keeps its name without the trailing slash
            if name_len > 1 {
                &raw_name[..name_len - 1]
            } else {
                raw_name
            }
        } else {
            raw_name
        };
        // the local header decides where the contents really start
        let offset;
        if !is_dir {
            if header_offset + 30 > all.len() || &all[header_offset..header_offset + 4] != LOCAL_SIG
            {
                return Err(prefix(
                    "phar error: internal corruption (cannot read local file header)",
                ));
            }
            let local_name_len = get16(all, header_offset + 26) as usize;
            let local_extra_len = get16(all, header_offset + 28) as usize;
            if local_name_len != name.len() {
                return Err(prefix(
                    "phar error: internal corruption (local file header does not match central directory)",
                ));
            }
            offset = header_offset + 30 + name.len() + local_extra_len;
        } else {
            offset = header_offset + 30 + name.len() + extra_len;
        }
        if name == b".phar/signature.bin" {
            // zip.c:496 — OpenSSL RSA signatures can be large, but not unbounded
            if uncompsize > 0x10000 {
                return Err(prefix("signatures larger than 64 KiB are not supported"));
            }
            let end = offset + uncompsize as usize;
            if end > all.len() {
                return Err(prefix("signature cannot be read"));
            }
            let sig = &all[offset..end];
            if sig.len() <= 8 {
                return Err(prefix("signature cannot be read"));
            }
            sig_flags = get32(sig, 0);
            // the hash covers everything before the signature blob, then the
            // central directory, then the archive comment (EOCD comment_len,
            // not this entry's file comment)
            let mut body = Vec::new();
            body.extend_from_slice(&all[..header_offset]);
            body.extend_from_slice(&all[cdir_offset..p]);
            let archive_comment_len = get16(all, eocd + 20) as usize;
            if archive_comment_len != 0 {
                body.extend_from_slice(&all[eocd + 22..eocd + 22 + archive_comment_len]);
            }
            signature = Some(
                super::verify_signature(sig_flags, &body, body.len(), &sig[8..], fname)
                    .map_err(|e| prefix(&format!("signature cannot be verified: {e}")))?,
            );
            if i != count - 1 {
                return Err(prefix("entries exist after signature, invalid phar"));
            }
            p = name_start + name_len + extra_len + comment_len;
            continue;
        }
        let mut e = Entry {
            filename: name.to_vec(),
            uncompressed_filesize: uncompsize,
            compressed_filesize: compsize,
            crc32,
            timestamp: d2u_time(dtime, ddate),
            flags: PHAR_ENT_PERM_DEF_FILE,
            offset: offset as u64,
            header_offset: header_offset as u64,
            is_dir,
            is_zip: true,
            is_crc_checked: true,
            inode: super::inode_of(fname, name),
            ..Entry::default()
        };
        if is_dir {
            e.flags |= PHAR_ENT_PERM_DEF_DIR;
        }
        if comment_len != 0 {
            e.metadata = Some(crate::zval::ZStr::from_slice(
                &all[name_start + name_len + extra_len
                    ..name_start + name_len + extra_len + comment_len],
            ));
        }
        // the ASi "nu" extra field carries the unix permissions
        let extra = &all[name_start + name_len..name_start + name_len + extra_len];
        process_extra(extra, &mut e).map_err(|m| prefix(m))?;
        a.add_virtual_dirs(&e.filename);
        match method {
            COMP_NONE => {}
            COMP_DEFLATE => e.flags |= PHAR_ENT_COMPRESSED_GZ,
            COMP_BZIP2 => e.flags |= PHAR_ENT_COMPRESSED_BZ2,
            1 => {
                return Err(prefix(
                    "unsupported compression method (Shrunk) used in this zip",
                ));
            }
            2..=5 => {
                return Err(prefix(
                    "unsupported compression method (Reduce) used in this zip",
                ));
            }
            6 => {
                return Err(prefix(
                    "unsupported compression method (Implode) used in this zip",
                ));
            }
            7 => {
                return Err(prefix(
                    "unsupported compression method (Tokenize) used in this zip",
                ));
            }
            9 => {
                return Err(prefix(
                    "unsupported compression method (Deflate64) used in this zip",
                ));
            }
            10 => {
                return Err(prefix(
                    "unsupported compression method (PKWare Implode/old IBM TERSE) used in this zip",
                ));
            }
            14 => {
                return Err(prefix(
                    "unsupported compression method (LZMA) used in this zip",
                ));
            }
            18 => {
                return Err(prefix(
                    "unsupported compression method (IBM TERSE) used in this zip",
                ));
            }
            19 => {
                return Err(prefix(
                    "unsupported compression method (IBM LZ77) used in this zip",
                ));
            }
            97 => {
                return Err(prefix(
                    "unsupported compression method (WavPack) used in this zip",
                ));
            }
            98 => {
                return Err(prefix(
                    "unsupported compression method (PPMd) used in this zip",
                ));
            }
            _ => {
                return Err(prefix(
                    "unsupported compression method (unknown) used in this zip",
                ));
            }
        }
        if let Some(extension) = capabilities.missing_entry(e.flags) {
            return Err(prefix(&format!("{extension} extension is required")));
        }
        if e.filename == b".phar/alias.txt" && actual_alias.is_none() {
            // zip.c:652-723 inflates through a stream filter and keeps the
            // actual byte count, not the claimed uncompressed size (gh25089).
            actual_alias = Some(read_zip_alias(all, &e, fname)?);
        }
        if e.timestamp != 0 {
            if a.max_timestamp == 0 {
                a.min_timestamp = e.timestamp;
                a.max_timestamp = e.timestamp;
            } else {
                a.min_timestamp = a.min_timestamp.min(e.timestamp);
                a.max_timestamp = a.max_timestamp.max(e.timestamp);
            }
        }
        a.manifest.push(e);
        p = name_start + name_len + extra_len + comment_len;
    }
    a.sig_flags = sig_flags;
    a.signature = signature;
    // a zip with no stub is a plain data archive, as in `phar_parse_zipfile`
    if a.find(b".phar/stub.php").is_none() {
        a.is_data = true;
    }
    // zip.c:755 — unsigned executable zips need a hash when require_hash is on
    if !a.is_data && super::state_require_hash() && a.signature.is_none() {
        return Err(prefix("signature is missing"));
    }
    apply_alias(&mut a, fname, alias, actual_alias)?;
    Ok(a)
}

/// Inflate `.phar/alias.txt` the way zip.c does: keep whatever the codec
/// produced, ignoring a lying uncompressed-size field.
fn read_zip_alias(all: &[u8], e: &Entry, fname: &[u8]) -> Result<Vec<u8>, String> {
    let start = e.offset as usize;
    let end = start + e.compressed_filesize as usize;
    if end > all.len() {
        return Err(format!(
            "phar error: unable to read in alias, truncated in zip-based phar \"{}\"",
            String::from_utf8_lossy(fname)
        ));
    }
    let raw = &all[start..end];
    let out = match e.flags & PHAR_ENT_COMPRESSION_MASK {
        PHAR_ENT_COMPRESSED_GZ => compression::decompress(compression::Codec::Deflate, raw)
            .ok_or_else(|| {
                format!(
                    "phar error: unable to decompress alias, zlib filter creation failed in zip-based phar \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?,
        PHAR_ENT_COMPRESSED_BZ2 => compression::decompress(compression::Codec::Bzip2, raw)
            .ok_or_else(|| {
                format!(
                    "phar error: unable to read in alias, bzip2 filter creation failed in zip-based phar \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?,
        _ => raw.to_vec(),
    };
    if out.is_empty() {
        return Err(format!(
            "phar error: unable to read in alias, truncated in zip-based phar \"{}\"",
            String::from_utf8_lossy(fname)
        ));
    }
    Ok(out)
}

/// Format an invalid-alias diagnostic, truncating long aliases the way
/// tar.c does (`buf[50] = '.'` …) so EXPECTF lines stay short.
fn invalid_alias_msg(kind: &str, alias: &[u8], fname: &[u8]) -> String {
    let shown = if alias.len() > 50 {
        let mut s = alias[..50].to_vec();
        s.extend_from_slice(b"...");
        String::from_utf8_lossy(&s).into_owned()
    } else {
        String::from_utf8_lossy(alias).into_owned()
    };
    format!(
        "phar error: invalid alias \"{shown}\" in {kind}-based phar \"{}\"",
        String::from_utf8_lossy(fname)
    )
}

/// The alias/archivename rules shared by the tar and zip parsers.
fn apply_alias(
    a: &mut Archive,
    fname: &[u8],
    explicit: Option<&[u8]>,
    actual: Option<Vec<u8>>,
) -> Result<(), String> {
    match actual {
        Some(al) => {
            if !super::stream::validate_alias(&al) {
                return Err(invalid_alias_msg("zip", &al, fname));
            }
            a.alias = al;
            a.is_temporary_alias = false;
        }
        None => match explicit.filter(|x| !x.is_empty()) {
            Some(x) => {
                a.alias = x.to_vec();
                a.is_temporary_alias = true;
            }
            None => {
                a.alias = fname.to_vec();
                a.is_temporary_alias = true;
            }
        },
    }
    Ok(())
}

/// `phar_zip_process_extra`: pick up the mode from an ASi "nu" field and the
/// timestamp from an "UT" field. A truncated sub-header is a hard error
/// (zip.c:57-66).
fn process_extra(mut extra: &[u8], e: &mut Entry) -> Result<(), &'static str> {
    while !extra.is_empty() {
        if extra.len() < 4 {
            return Err("Unable to process extra field header for file in central directory");
        }
        let tag = [extra[0], extra[1]];
        let size = get16(extra, 2) as usize;
        let body = &extra[4..];
        if body.len() < size {
            return Err("Unable to process extra field header for file in central directory");
        }
        if &tag == b"UT" && size >= 5 {
            if body[0] & 1 != 0 {
                e.timestamp = get32(body, 1);
            }
        } else if &tag == b"nu" {
            // crc32(4) perms(2) ...
            if size >= 6 {
                e.flags &= PHAR_ENT_COMPRESSION_MASK;
                e.flags |= get16(body, 4) as u32 & PHAR_ENT_PERM_MASK;
            }
        }
        extra = &body[size..];
    }
    Ok(())
}

/// `phar_zip_flush`: write the archive back. `existing` is the current image,
/// used for entries that were not modified.
pub fn flush_zip(a: &mut Archive, existing: &[u8]) -> Result<Vec<u8>, String> {
    flush_zip_stub(a, existing, None)
}

const ZIP_NEWSTUB: &[u8] = b"<?php // zip-based phar archive stub file\n__HALT_COMPILER();";

/// `phar_zip_flush` with `is_default_stub`: write `NEWSTUB` verbatim.
pub fn flush_zip_default_stub(a: &mut Archive, existing: &[u8]) -> Result<Vec<u8>, String> {
    upsert_stub(a, ZIP_NEWSTUB);
    flush_zip_stub(a, existing, None)
}

/// The same, with a replacement `.phar/stub.php`.
pub fn flush_zip_stub(
    a: &mut Archive,
    existing: &[u8],
    stub: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    // the stub entry is updated before the manifest is written
    match stub {
        Some(st) => {
            const HALT: &[u8] = b"__HALT_COMPILER();";
            let Some(pos) = super::find_ci(st, HALT) else {
                return Err(format!(
                    "illegal stub for zip-based phar \"{}\"",
                    String::from_utf8_lossy(&a.fname)
                ));
            };
            let mut full = st[..pos + HALT.len()].to_vec();
            full.extend_from_slice(b" ?>\r\n");
            upsert_stub(a, &full);
        }
        None if !a.is_data && a.find(b".phar/stub.php").is_none() => {
            upsert_stub(a, ZIP_NEWSTUB);
        }
        None => {}
    }
    // zip.c:1286 — persist a real alias as `.phar/alias.txt`, else drop it
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    if !a.is_temporary_alias && !a.alias.is_empty() {
        let al = a.alias.clone();
        upsert_alias(a, &al, now);
    } else {
        a.manifest.retain(|x| x.filename != b".phar/alias.txt");
    }
    let mut files = Vec::new();
    let mut central = Vec::new();
    let mut count = 0u16;
    // the signature entry is written last, after it can be computed
    let sig_flags = if a.is_data && a.sig_flags == 0 {
        0
    } else if a.sig_flags == 0 {
        PHAR_SIG_SHA256
    } else {
        a.sig_flags
    };

    let entries: Vec<Entry> = a
        .manifest
        .iter()
        .filter(|e| !e.is_deleted)
        .cloned()
        .collect();
    for mut e in entries {
        let mut content = match &e.content {
            Some(c) => c.clone(),
            None if e.is_dir => Vec::new(),
            None => {
                // zip.c:1145 — missing old image / unreadable span is fatal
                // (gh24531 after rename). Do not invent empty contents.
                match entry_content(existing, &e, &a.fname) {
                    Ok(c) => c,
                    Err(_) => {
                        return Err(format!(
                            "unable to copy contents of file \"{}\" while creating zip-based phar \"{}\"",
                            String::from_utf8_lossy(&e.filename),
                            String::from_utf8_lossy(&a.fname)
                        ));
                    }
                }
            }
        };
        if e.is_dir {
            content.clear();
        }
        if !e.is_dir {
            if e.is_modified || e.content.is_some() {
                e.crc32 = crc32fast::hash(&content);
            }
            e.uncompressed_filesize = content.len() as u32;
        }
        let stored = super::compress_for(e.flags, &content)?;
        e.compressed_filesize = if e.is_dir { 0 } else { stored.len() as u32 };
        if e.is_modified && !e.is_dir {
            e.timestamp = now;
        }
        e.header_offset = files.len() as u64;
        write_zip_entry(
            &mut files,
            &mut central,
            &e,
            if e.is_dir { &[] } else { &stored },
            true,
        );
        count += 1;
        a.manifest
            .iter_mut()
            .find(|x| x.filename == e.filename)
            .map(|x| {
                x.header_offset = e.header_offset;
                x.crc32 = e.crc32;
                x.compressed_filesize = e.compressed_filesize;
                x.uncompressed_filesize = e.uncompressed_filesize;
                x.timestamp = e.timestamp;
                x.is_modified = false;
                x.content = None;
                // 30-byte local header, the name (plus a '/' for a dir) and the
                // 18-byte "nu" extra field
                x.offset = e.header_offset
                    + 30
                    + (e.filename.len() + usize::from(e.is_dir) + PERMISSIONS_EXTRA_SIZE) as u64;
            });
    }

    // `.phar/signature.bin`, over local files + central directory + comment
    if sig_flags != 0 {
        let mut body = files.clone();
        body.extend_from_slice(&central);
        if let Some(m) = &a.metadata {
            body.extend_from_slice(m.as_bytes());
        }
        let digest = create_signature(sig_flags, &body)?;
        let mut blob = Vec::new();
        put32(&mut blob, sig_flags);
        // zip.c writes an 8-byte header: flags, then the signature length
        put32(&mut blob, digest.len() as u32);
        blob.extend_from_slice(&digest);
        // phar_zip_applysignature zero-initializes the entry (timestamp 0,
        // perms 0) before writing it
        let e = Entry {
            filename: b".phar/signature.bin".to_vec(),
            uncompressed_filesize: blob.len() as u32,
            compressed_filesize: blob.len() as u32,
            crc32: crc32fast::hash(&blob),
            timestamp: 0,
            flags: 0,
            is_zip: true,
            is_crc_checked: true,
            header_offset: files.len() as u64,
            ..Entry::default()
        };
        write_zip_entry(&mut files, &mut central, &e, &blob, true);
        count += 1;
        a.sig_flags = sig_flags;
        a.signature = Some(signature_hex(&digest));
    }

    let cdir_offset = files.len() as u32;
    let cdir_size = central.len() as u32;
    let mut out = files;
    out.extend_from_slice(&central);
    out.extend_from_slice(EOCD_SIG);
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // central directory disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    put32(&mut out, cdir_size);
    put32(&mut out, cdir_offset);
    let comment = a
        .metadata
        .as_ref()
        .map(|m| m.as_bytes().to_vec())
        .unwrap_or_default();
    out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.extend_from_slice(&comment);
    a.is_brandnew = false;
    Ok(out)
}

/// Install `.phar/stub.php` with `content`.
fn upsert_stub(a: &mut Archive, content: &[u8]) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    let e = Entry {
        filename: b".phar/stub.php".to_vec(),
        content: Some(content.to_vec()),
        uncompressed_filesize: content.len() as u32,
        compressed_filesize: content.len() as u32,
        crc32: crc32fast::hash(content),
        timestamp: now,
        flags: PHAR_ENT_PERM_DEF_FILE,
        is_zip: true,
        is_crc_checked: true,
        is_modified: true,
        ..Entry::default()
    };
    a.manifest.retain(|x| x.filename != b".phar/stub.php");
    // zip.c appends the stub after existing entries so user files come first
    a.manifest.push(e);
}

/// Install `.phar/alias.txt` with the archive's persistent alias.
fn upsert_alias(a: &mut Archive, alias: &[u8], now: u32) {
    let e = Entry {
        filename: b".phar/alias.txt".to_vec(),
        content: Some(alias.to_vec()),
        uncompressed_filesize: alias.len() as u32,
        compressed_filesize: alias.len() as u32,
        crc32: crc32fast::hash(alias),
        timestamp: now,
        flags: PHAR_ENT_PERM_DEF_FILE,
        is_zip: true,
        is_crc_checked: true,
        is_modified: true,
        ..Entry::default()
    };
    a.manifest.retain(|x| x.filename != b".phar/alias.txt");
    a.manifest.push(e);
}

// ASi Unix permissions record including the tag and size words.
const PERMISSIONS_EXTRA_SIZE: usize = 18;

/// One local header + data + central header, in `phar_zip_changed_apply`'s
/// layout.
fn write_zip_entry(files: &mut Vec<u8>, central: &mut Vec<u8>, e: &Entry, data: &[u8], _mod: bool) {
    let name = &e.filename;
    let mut local = Vec::new();
    let mut cen = Vec::new();
    let (dtime, ddate) = u2d_time(e.timestamp);
    let method = match e.compression() {
        PHAR_ENT_COMPRESSED_GZ => COMP_DEFLATE,
        PHAR_ENT_COMPRESSED_BZ2 => COMP_BZIP2,
        _ => COMP_NONE,
    };
    let flags: u16 = 1 << 11;
    let name_len = name.len() + usize::from(e.is_dir);
    // the ASi "nu" extra field: crc32 over the mode, then perms
    let mut extra = Vec::new();
    extra.extend_from_slice(b"nu");
    extra.extend_from_slice(&((PERMISSIONS_EXTRA_SIZE - 4) as u16).to_le_bytes());
    let perms = (e.flags & PHAR_ENT_PERM_MASK) as u16;
    put32(&mut extra, crc32fast::hash(&perms.to_le_bytes()));
    extra.extend_from_slice(&perms.to_le_bytes());
    extra.extend_from_slice(&0u32.to_le_bytes()); // sizdev
    extra.extend_from_slice(&0u16.to_le_bytes()); // uid
    extra.extend_from_slice(&0u16.to_le_bytes()); // gid

    // zip.c memset's the local/central headers to 0 before filling fields, so
    // version-needed, version-made-by and external attributes stay 0
    local.extend_from_slice(LOCAL_SIG);
    local.extend_from_slice(&0u16.to_le_bytes()); // version needed
    local.extend_from_slice(&flags.to_le_bytes());
    local.extend_from_slice(&method.to_le_bytes());
    local.extend_from_slice(&dtime.to_le_bytes());
    local.extend_from_slice(&ddate.to_le_bytes());
    put32(&mut local, e.crc32);
    put32(&mut local, e.compressed_filesize);
    put32(&mut local, e.uncompressed_filesize);
    local.extend_from_slice(&(name_len as u16).to_le_bytes());
    local.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    local.extend_from_slice(name);
    if e.is_dir {
        local.push(b'/');
    }
    local.extend_from_slice(&extra);
    local.extend_from_slice(data);
    files.extend_from_slice(&local);

    cen.extend_from_slice(CENTRAL_SIG);
    cen.extend_from_slice(&0u16.to_le_bytes()); // version made by
    cen.extend_from_slice(&0u16.to_le_bytes()); // version needed
    cen.extend_from_slice(&flags.to_le_bytes());
    cen.extend_from_slice(&method.to_le_bytes());
    cen.extend_from_slice(&dtime.to_le_bytes());
    cen.extend_from_slice(&ddate.to_le_bytes());
    put32(&mut cen, e.crc32);
    put32(&mut cen, e.compressed_filesize);
    put32(&mut cen, e.uncompressed_filesize);
    cen.extend_from_slice(&(name_len as u16).to_le_bytes());
    cen.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    let comment = e
        .metadata
        .as_ref()
        .map(|m| m.as_bytes().to_vec())
        .unwrap_or_default();
    cen.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    cen.extend_from_slice(&0u16.to_le_bytes()); // disk number
    cen.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
    put32(&mut cen, 0); // external attributes (left zero by zip.c)
    put32(&mut cen, e.header_offset as u32);
    cen.extend_from_slice(name);
    if e.is_dir {
        cen.push(b'/');
    }
    cen.extend_from_slice(&extra);
    cen.extend_from_slice(&comment);
    central.extend_from_slice(&cen);
}

/// A zip-based archive object for `PharData`.
pub fn wrap(a: Archive) -> Rc<RefCell<Archive>> {
    Rc::new(RefCell::new(a))
}

/// `Phar::isFileFormat(Phar::ZIP)` for an archive parsed as zip.
pub fn is_zip(a: &Archive) -> bool {
    a.is_zip
}

/// Read one entry's content through the zip path.
pub fn content(vm: &mut Vm, a: &Archive, name: &[u8]) -> Option<Vec<u8>> {
    let e = a.find(name)?;
    let raw = super::read_file(&a.fname).unwrap_or_default();
    entry_content(&raw, e, &a.fname).ok().or_else(|| {
        let _ = vm;
        None
    })
}
