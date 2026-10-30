//! tar-based phars (`ext/phar/tar.c`).
//!
//! Only what phar itself writes is produced (ustar headers, GNU long names);
//! reading accepts both ustar and the older pre-ustar layout, as tar.c does.

use super::{
    Archive, Entry, PHAR_ENT_PERM_DEF_DIR, PHAR_ENT_PERM_DEF_FILE, PHAR_ENT_PERM_MASK,
    create_signature, entry_content, signature_hex,
};

const BLOCK: usize = 512;

const TAR_FILE: u8 = b'0';
const TAR_LINK: u8 = b'1';
const TAR_SYMLINK: u8 = b'2';
const TAR_DIR: u8 = b'5';
const TAR_LONGLINK: u8 = b'K';
const TAR_LONGNAME: u8 = b'L';
const TAR_GLOBAL_HDR: u8 = b'g';
const TAR_FILE_HDR: u8 = b'x';

/// `phar_tar_number`: an octal field, with the base-256 fallback GNU tar uses.
fn tar_number(f: &[u8]) -> u64 {
    if f.first().is_some_and(|&b| b & 0x80 != 0) {
        // base-256: the first byte's low bit is the sign
        let mut v: u64 = 0;
        for (i, &b) in f.iter().enumerate() {
            let b = if i == 0 { b & 0x7f } else { b };
            v = v.wrapping_mul(256).wrapping_add(b as u64);
        }
        return v;
    }
    let mut v: u64 = 0;
    let mut seen = false;
    for &b in f {
        if (b'0'..=b'7').contains(&b) {
            v = v.saturating_mul(8).saturating_add((b - b'0') as u64);
            seen = true;
        } else if b == b' ' || b == 0 {
            if seen {
                break;
            }
        } else {
            break;
        }
    }
    v
}

/// `phar_tar_octal`: `width` octal digits, space padded.
fn tar_octal(out: &mut [u8], v: u64) -> bool {
    let s = format!("{:0width$o}", v, width = out.len() - 1);
    if s.len() > out.len() - 1 {
        return false;
    }
    out[..s.len()].copy_from_slice(s.as_bytes());
    out[s.len()] = 0;
    true
}

fn checksum(buf: &[u8], len: usize) -> u32 {
    buf[..len].iter().map(|&b| b as u32).sum()
}

/// `phar_is_tar`.
pub fn is_tar(buf: &[u8], fname: &[u8]) -> bool {
    if buf.len() < BLOCK || buf.starts_with(b"<?php") {
        return false;
    }
    let want = tar_number(&buf[148..156]);
    let mut copy = buf[..BLOCK].to_vec();
    copy[148..156].copy_from_slice(b"        ");
    let ok = want == checksum(&copy, BLOCK) as u64;
    if !ok {
        let base = match fname.iter().rposition(|&c| c == b'/') {
            Some(i) => &fname[i..],
            None => fname,
        };
        if let Some(i) = find(base, b".tar")
            && (base.get(i + 4).is_none() || base[i + 4] == b'.')
        {
            return true;
        }
    }
    ok
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn cstr(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&c| c == 0).unwrap_or(field.len());
    &field[..end]
}

/// `phar_tar_type_has_data`.
fn type_has_data(t: u8) -> bool {
    matches!(
        t,
        0 | TAR_FILE | TAR_DIR | TAR_LINK | TAR_SYMLINK | TAR_GLOBAL_HDR | TAR_FILE_HDR
    )
}

/// `phar_parse_tarfile`.
pub fn parse_tarfile(all: &[u8], fname: &[u8], alias: Option<&[u8]>) -> Result<Archive, String> {
    let prefix = |m: &str| format!("phar error: {m}");
    if all.len() < BLOCK {
        return Err(format!(
            "phar error: \"{}\" is not a tar file or is truncated",
            String::from_utf8_lossy(fname)
        ));
    }
    let totalsize = all.len();
    // tar.c:280 reads the ustar magic field, not the file's first bytes
    let mut old = &all[257..262] != b"ustar";
    let mut a = Archive::new(fname.to_vec());
    a.is_tar = true;
    a.ext_len = super::ext_len_of(fname);
    let mut pos = 0usize;
    let mut long_name: Option<Vec<u8>> = None;
    let mut sig_flags = 0u32;
    let mut signature: Option<Vec<u8>> = None;
    let mut actual_alias: Option<Vec<u8>> = None;
    let mut first = true;
    loop {
        if pos + BLOCK > totalsize {
            return Err(prefix(&format!(
                "\"{}\" is a corrupted tar file (truncated)",
                String::from_utf8_lossy(fname)
            )));
        }
        let hdr = &all[pos..pos + BLOCK];
        let sum1 = tar_number(&hdr[148..156]);
        if sum1 == 0 && checksum(hdr, BLOCK) == 0 {
            break;
        }
        let mut copy = hdr.to_vec();
        copy[148..156].copy_from_slice(b"        ");
        let mut sum2 = checksum(&copy, if old { 257 } else { BLOCK }) as u64;
        if old && sum2 != sum1 {
            // a ustar tar that forgot to set its magic: retry over the full
            // block (tar.c:311)
            let sum3 = checksum(&copy, BLOCK) as u64;
            if sum3 == sum1 {
                sum2 = sum3;
                old = false;
            }
        }
        let size = tar_number(&hdr[124..136]) as usize;
        let typeflag = hdr[156];
        let name = cstr(&hdr[0..100]);
        let prefix_field = cstr(&hdr[345..500]);
        if typeflag == TAR_LONGLINK {
            return Err(prefix(&format!(
                "\"{}\" is a tar file with an unsupported GNU long link entry",
                String::from_utf8_lossy(fname)
            )));
        }
        if !old && (typeflag == TAR_GLOBAL_HDR || typeflag == TAR_FILE_HDR) {
            pos += BLOCK + ((size + 511) & !511);
            continue;
        }
        if (old || prefix_field.is_empty()) && name == b".phar/signature.bin" {
            if size > 511 {
                return Err(prefix(&format!(
                    "tar-based phar \"{}\" has signature that is larger than 511 bytes, cannot process",
                    String::from_utf8_lossy(fname)
                )));
            }
            let start = pos + BLOCK;
            if start + size > totalsize || size <= 8 {
                return Err(prefix(&format!(
                    "tar-based phar \"{}\" signature cannot be read",
                    String::from_utf8_lossy(fname)
                )));
            }
            let sig = &all[start..start + size];
            sig_flags = u32::from_le_bytes([sig[0], sig[1], sig[2], sig[3]]);
            let end_of_tar = pos;
            signature = Some(
                super::verify_signature(sig_flags, all, end_of_tar, &sig[8..]).map_err(|e| {
                    format!(
                        "phar error: tar-based phar \"{}\" signature cannot be verified: {e}",
                        String::from_utf8_lossy(fname)
                    )
                })?,
            );
            pos += BLOCK + ((size + 511) & !511);
            // nothing but zero blocks may follow
            while pos + BLOCK <= totalsize {
                if checksum(&all[pos..pos + BLOCK], BLOCK) != 0 {
                    return Err(prefix(&format!(
                        "\"{}\" has entries after signature, invalid phar",
                        String::from_utf8_lossy(fname)
                    )));
                }
                pos += BLOCK;
            }
            break;
        }
        if typeflag == TAR_LONGNAME {
            if size == 0 || size > totalsize {
                return Err(prefix(&format!(
                    "\"{}\" is a corrupted tar file (invalid entry size)",
                    String::from_utf8_lossy(fname)
                )));
            }
            let start = pos + BLOCK;
            if start + size > totalsize {
                return Err(prefix(&format!(
                    "\"{}\" is a corrupted tar file (truncated)",
                    String::from_utf8_lossy(fname)
                )));
            }
            long_name = Some(cstr(&all[start..start + size]).to_vec());
            pos += BLOCK + ((size + 511) & !511);
            continue;
        }
        let raw_name: Vec<u8> = match long_name.take() {
            Some(n) => n,
            None => {
                if !old && !prefix_field.is_empty() {
                    let mut n = prefix_field.to_vec();
                    n.push(b'/');
                    n.extend_from_slice(name);
                    n
                } else {
                    name.to_vec()
                }
            }
        };
        let mut fname_entry = raw_name.clone();
        if fname_entry.last() == Some(&b'/') {
            fname_entry.pop();
        }
        if sum1 != sum2 as u64 {
            return Err(prefix(&format!(
                "\"{}\" is a corrupted tar file (checksum mismatch of file \"{}\")",
                String::from_utf8_lossy(fname),
                String::from_utf8_lossy(&fname_entry)
            )));
        }
        let mode = tar_number(&hdr[100..108]) as u32;
        let mut tar_type = if old && typeflag == 0 {
            TAR_FILE
        } else {
            typeflag
        };
        if old && tar_type == TAR_FILE && mode & 0o170000 == 0o040000 {
            tar_type = TAR_DIR;
        }
        let mut e = Entry {
            filename: fname_entry.clone(),
            uncompressed_filesize: size as u32,
            compressed_filesize: size as u32,
            timestamp: tar_number(&hdr[136..148]) as u32,
            flags: mode & PHAR_ENT_PERM_MASK,
            offset: (pos + BLOCK) as u64,
            header_offset: pos as u64,
            is_dir: tar_type == TAR_DIR,
            is_tar: true,
            is_crc_checked: true,
            inode: super::inode_of(fname, &fname_entry),
            ..Entry::default()
        };
        if e.is_dir {
            e.flags |= PHAR_ENT_PERM_DEF_DIR;
        }
        let linkname = cstr(&hdr[157..257]).to_vec();
        if tar_type == TAR_LINK || tar_type == TAR_SYMLINK {
            e.link = Some(linkname);
        }
        if e.filename == b".phar/alias.txt" && actual_alias.is_none() {
            let start = pos + BLOCK;
            if size <= 511 && start + size <= totalsize {
                actual_alias = Some(all[start..start + size].to_vec());
            }
        }
        if !e.is_dir && size > 0 {
            e.content = None;
        }
        if first {
            a.min_timestamp = e.timestamp;
            a.max_timestamp = e.timestamp;
            first = false;
        } else if e.timestamp != 0 {
            a.min_timestamp = a.min_timestamp.min(e.timestamp);
            a.max_timestamp = a.max_timestamp.max(e.timestamp);
        }
        a.add_virtual_dirs(&e.filename);
        a.manifest.retain(|x| x.filename != e.filename);
        a.manifest.push(e);
        if type_has_data(typeflag) {
            pos += BLOCK + ((size + 511) & !511);
        } else {
            pos += BLOCK;
        }
        if pos == totalsize {
            break;
        }
    }
    if a.find(b".phar/stub.php").is_none() {
        a.is_data = true;
    }
    a.sig_flags = sig_flags;
    a.signature = signature;
    match actual_alias {
        Some(al) => {
            a.alias = al;
            a.is_temporary_alias = false;
            a.alias_explicit = true;
        }
        None => match alias.filter(|x| !x.is_empty()) {
            Some(x) => {
                a.alias = x.to_vec();
                a.is_temporary_alias = true;
                a.alias_explicit = true;
            }
            None => {
                a.alias = fname.to_vec();
                a.is_temporary_alias = true;
            }
        },
    }
    Ok(a)
}

/// `phar_tar_flush`.
pub fn flush_tar(a: &mut Archive, existing: &[u8]) -> Result<Vec<u8>, String> {
    flush_tar_stub(a, existing, None)
}

pub fn flush_tar_stub(
    a: &mut Archive,
    existing: &[u8],
    stub: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    const NEWSTUB: &[u8] = b"<?php // tar-based phar archive stub file\n__HALT_COMPILER();";
    let mut out = Vec::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);

    // an executable tar phar carries the default stub as `.phar/stub.php`
    if let Some(st) = stub {
        upsert(a, b".phar/stub.php", st, now);
    } else if !a.is_data && a.find(b".phar/stub.php").is_none() {
        a.manifest.push(Entry {
            filename: b".phar/stub.php".to_vec(),
            content: Some(NEWSTUB.to_vec()),
            uncompressed_filesize: NEWSTUB.len() as u32,
            compressed_filesize: NEWSTUB.len() as u32,
            crc32: crc32fast::hash(NEWSTUB),
            timestamp: now,
            flags: PHAR_ENT_PERM_DEF_FILE,
            is_tar: true,
            is_crc_checked: true,
            is_modified: true,
            ..Entry::default()
        });
    }
    if !a.is_temporary_alias && !a.alias.is_empty() {
        let al = a.alias.clone();
        upsert(a, b".phar/alias.txt", &al, now);
    }
    if let Some(m) = a.metadata.clone() {
        upsert(a, b".phar/.metadata.bin", m.as_bytes(), now);
    }

    let mut names: Vec<Vec<u8>> = a.live_entries().map(|e| e.filename.clone()).collect();
    // a signature goes last, after everything it covers
    names.retain(|n| n != b".phar/signature.bin");
    let sig_flags = if a.is_data && a.sig_flags == 0 {
        0
    } else if a.sig_flags == 0 {
        super::PHAR_SIG_SHA256
    } else {
        a.sig_flags
    };
    for name in &names {
        let e = a.find(name).cloned().unwrap();
        let content = match &e.content {
            Some(c) => c.clone(),
            None if e.is_dir => Vec::new(),
            None => entry_content(existing, &e, &a.fname).unwrap_or_default(),
        };
        write_header(&mut out, &e.filename, e.flags, &content, &e)?;
        let start = out.len() - content.len();
        if let Some(x) = a.find_mut(&e.filename) {
            x.offset = start as u64;
            x.uncompressed_filesize = content.len() as u32;
            x.compressed_filesize = content.len() as u32;
            x.crc32 = crc32fast::hash(&content);
            x.is_modified = false;
        }
    }
    if sig_flags != 0 {
        let digest = create_signature(sig_flags, &out)?;
        let mut blob = Vec::new();
        blob.extend_from_slice(&sig_flags.to_le_bytes());
        // tar.c writes an 8-byte header: flags, then the signature length
        blob.extend_from_slice(&(digest.len() as u32).to_le_bytes());
        blob.extend_from_slice(&digest);
        let mut hdr = [0u8; BLOCK];
        write_name(&mut hdr, b".phar/signature.bin");
        tar_octal(&mut hdr[100..108], 0o644);
        tar_octal(&mut hdr[108..116], 0);
        tar_octal(&mut hdr[116..124], 0);
        tar_octal(&mut hdr[124..136], blob.len() as u64);
        tar_octal(&mut hdr[136..148], now as u64);
        hdr[156] = TAR_FILE;
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        hdr[148..156].copy_from_slice(b"        ");
        let sum = checksum(&hdr, BLOCK);
        tar_octal(&mut hdr[148..156], sum as u64);
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&blob);
        out.resize(out.len() + pad_to(blob.len()), 0);
        a.sig_flags = sig_flags;
        a.signature = Some(signature_hex(&digest));
    }
    // two zero blocks close the archive
    out.resize(out.len() + 2 * BLOCK, 0);
    a.is_brandnew = false;
    Ok(out)
}

fn upsert(a: &mut Archive, name: &[u8], content: &[u8], now: u32) {
    let e = Entry {
        filename: name.to_vec(),
        content: Some(content.to_vec()),
        uncompressed_filesize: content.len() as u32,
        compressed_filesize: content.len() as u32,
        crc32: crc32fast::hash(content),
        timestamp: now,
        flags: PHAR_ENT_PERM_DEF_FILE,
        is_tar: true,
        is_crc_checked: true,
        is_modified: true,
        ..Entry::default()
    };
    a.manifest.retain(|x| x.filename != name);
    a.manifest.push(e);
}

fn pad_to(len: usize) -> usize {
    (BLOCK - len % BLOCK) % BLOCK
}

fn write_name(hdr: &mut [u8; BLOCK], name: &[u8]) {
    if name.len() <= 100 {
        hdr[..name.len()].copy_from_slice(name);
    } else {
        // split at a '/' so the prefix fits
        let split = name.len() - 101;
        let boundary = name[split..]
            .iter()
            .position(|&c| c == b'/')
            .map(|i| split + i);
        match boundary {
            Some(b) if b <= 155 => {
                hdr[345..345 + b].copy_from_slice(&name[..b]);
                hdr[..name.len() - b - 1].copy_from_slice(&name[b + 1..]);
            }
            _ => {
                hdr[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
            }
        }
    }
}

fn write_header(
    out: &mut Vec<u8>,
    name: &[u8],
    flags: u32,
    content: &[u8],
    e: &Entry,
) -> Result<(), String> {
    let mut hdr = [0u8; BLOCK];
    write_name(&mut hdr, name);
    tar_octal(&mut hdr[100..108], (flags & PHAR_ENT_PERM_MASK) as u64);
    tar_octal(&mut hdr[108..116], 0);
    tar_octal(&mut hdr[116..124], 0);
    tar_octal(&mut hdr[124..136], content.len() as u64);
    tar_octal(&mut hdr[136..148], e.timestamp as u64);
    hdr[156] = if e.is_dir {
        TAR_DIR
    } else if let Some(l) = &e.link {
        let _ = l;
        TAR_SYMLINK
    } else {
        TAR_FILE
    };
    if let Some(l) = &e.link {
        let n = l.len().min(100);
        hdr[157..157 + n].copy_from_slice(&l[..n]);
    }
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    hdr[148..156].copy_from_slice(b"        ");
    let sum = checksum(&hdr, BLOCK);
    tar_octal(&mut hdr[148..156], sum as u64);
    out.extend_from_slice(&hdr);
    if !content.is_empty() {
        out.extend_from_slice(content);
        out.resize(out.len() + pad_to(content.len()), 0);
    }
    Ok(())
}
