//! ext/standard/iptc.c: `iptcembed()` / `iptcparse()`.

use super::arg;
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// JPEG markers used by iptcembed
const M_SOS: u8 = 0xDA;
const M_APP0: u8 = 0xE0;
const M_APP1: u8 = 0xE1;
const M_APP13: u8 = 0xED;

/// `psheader`: the APP13 Photoshop IRB block, with its length patched later.
const PSHEADER: &[u8] = b"\xFF\xED\0\0Photoshop 3.0\08BIM\x04\x04\0\0\0\0";

/// The `php_iptc_*` helpers. `spool` mirrors the C code's `spoolbuf`: when
/// set, every byte `php_iptc_get1`/`php_iptc_put1` moves is also collected.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    spool: Vec<u8>,
    /// `spoolbuf_end`: the collected buffer's length. A read or write past it
    /// fails the way `php_iptc_get1`/`put1` report EOF (iptc.c:76)
    cap: usize,
    /// `spoolbuf != NULL`: only then is the output collected
    collect: bool,
    /// `spool > 0`: PUTC writes each byte to the output buffer as it goes
    emit: bool,
}

impl Cursor<'_> {
    fn new(data: &[u8], cap: usize, collect: bool, emit: bool) -> Cursor<'_> {
        Cursor {
            data,
            pos: 0,
            spool: Vec::new(),
            cap,
            collect,
            emit,
        }
    }
    /// `php_iptc_get1` with the spoolbuf: a byte read this way is collected,
    /// and written out when `spool > 0`. None is the helper's EOF, which the
    /// callers treat as end-of-image.
    fn get(&mut self, vm: &mut Vm) -> Option<u8> {
        let c = *self.data.get(self.pos)?;
        self.pos += 1;
        if self.emit {
            vm.echo_bytes(&[c]);
        }
        if self.collect {
            if self.spool.len() >= self.cap {
                return None;
            }
            self.spool.push(c);
        }
        Some(c)
    }
    /// `php_iptc_get1(fp, 0, 0, NULL)`: consumed, never collected.
    fn get_raw(&mut self) -> Option<u8> {
        let c = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(c)
    }
    /// `php_iptc_put1`: collected only. A full buffer is the `-1` the caller
    /// turns into `goto err`.
    fn put(&mut self, vm: &mut Vm, c: u8) -> bool {
        if self.emit {
            vm.echo_bytes(&[c]);
        }
        if self.collect {
            if self.spool.len() >= self.cap {
                return false;
            }
            self.spool.push(c);
        }
        true
    }
    /// `php_iptc_skip_variable`.
    fn skip_variable(&mut self, vm: &mut Vm) {
        let (Some(c1), Some(c2)) = (self.get(vm), self.get(vm)) else {
            return;
        };
        let len = (((c1 as i32) << 8) + c2 as i32) - 2;
        for _ in 0..len.max(0) {
            if self.get(vm).is_none() {
                return;
            }
        }
    }
    /// `php_iptc_skip_variable(fp, 0, 0, ...)`: the old APP13 is consumed
    /// without copying anything, so the replacement is the only one left.
    fn skip_variable_raw(&mut self) {
        let (Some(c1), Some(c2)) = (self.get_raw(), self.get_raw()) else {
            return;
        };
        let len = (((c1 as i32) << 8) + c2 as i32) - 2;
        for _ in 0..len.max(0) {
            if self.get_raw().is_none() {
                return;
            }
        }
    }
    /// `php_iptc_next_marker`: None at EOF, else the marker byte. Bytes the
    /// search swallows are collected; the marker byte is not.
    fn next_marker(&mut self, vm: &mut Vm) -> Option<u8> {
        let mut c = self.get(vm)?;
        while c != 0xFF {
            c = self.get(vm)?;
        }
        loop {
            c = self.get_raw()?;
            if c != 0xFF {
                return Some(c);
            }
            if !self.put(vm, 0xFF) {
                return None;
            }
        }
    }
    /// `php_iptc_read_remaining`: collect everything left.
    fn read_remaining(&mut self, vm: &mut Vm) {
        while self.get(vm).is_some() {}
    }
}

fn iptcembed(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mut iptcdata = vm.zval_to_bytes_silent(&arg(a, 0));
    let jpeg_file = vm.zval_to_bytes_silent(&arg(a, 1));
    let spool = crate::vm::ops::to_long(&arg(a, 2));
    if jpeg_file.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let read = {
        use crate::platform::OsStrExt;
        std::fs::read(std::ffi::OsStr::from_bytes(&jpeg_file))
    };
    let Ok(data) = read else {
        vm.warn(format!(
            "iptcembed(): Unable to open {}",
            String::from_utf8_lossy(&jpeg_file)
        ));
        return Zval::Bool(false);
    };
    // php_iptc_get1 with spool>0 copies to stdout too; a spool of 0 or 1
    // collects into spoolbuf when the buffer exists (spool < 2). The buffer is
    // `iptcdata_len + sizeof(psheader) + 1024 + 1 + st_size` bytes, and a
    // write past its end is an error (iptc.c:222).
    let st_size = {
        use crate::platform::OsStrExt;
        std::fs::metadata(std::ffi::OsStr::from_bytes(&jpeg_file))
            .map(|m| m.len() as usize)
            .unwrap_or(0)
    };
    let cap = iptcdata.len() + PSHEADER.len() + 1 + 1024 + 1 + st_size;
    let mut cur = Cursor::new(&data, cap, spool < 2, spool > 0);
    if cur.get_raw() != Some(0xFF) {
        return Zval::Bool(false);
    }
    if cur.get_raw() != Some(0xD8) {
        return Zval::Bool(false);
    }
    if !cur.put(vm, 0xFF) || !cur.put(vm, 0xD8) {
        return Zval::Bool(false);
    }
    let mut done = false;
    let mut written = false;
    while !done {
        let Some(marker) = cur.next_marker(vm) else {
            break;
        };
        if marker != M_APP13 && !cur.put(vm, marker) {
            return Zval::Bool(false);
        }
        match marker {
            M_APP13 => {
                // `php_iptc_skip_variable(fp, 0, 0, ...)`: the old block is
                // consumed and *not* copied, so it never reaches spoolbuf
                cur.skip_variable_raw();
                cur.get_raw(); // the already-copied 0xFF
                cur.read_remaining(vm);
                done = true;
            }
            M_APP0 | M_APP1 if !written => {
                written = true;
                cur.skip_variable(vm);
                if iptcdata.len() & 1 == 1 {
                    iptcdata.push(0); // make the length even
                }
                let total = iptcdata.len() + 28;
                let mut hdr = PSHEADER.to_vec();
                hdr[2] = (total >> 8) as u8;
                hdr[3] = (total & 0xff) as u8;
                let mut body = Vec::with_capacity(hdr.len() + 2 + iptcdata.len());
                body.extend_from_slice(&hdr);
                body.push((iptcdata.len() >> 8) as u8);
                body.push((iptcdata.len() & 0xff) as u8);
                body.extend_from_slice(&iptcdata);
                for b in body {
                    if !cur.put(vm, b) {
                        return Zval::Bool(false);
                    }
                }
            }
            M_SOS => {
                cur.read_remaining(vm);
                done = true;
            }
            _ => cur.skip_variable(vm),
        }
    }
    if spool < 2 {
        return Zval::Str(ZStr::new(cur.spool));
    }
    Zval::Bool(true)
}

/// `iptcparse`.
fn iptcparse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let b = vm.zval_to_bytes_silent(&arg(a, 0));
    let n = b.len();
    let mut inx = 0usize;
    while inx < n {
        if b[inx] == 0x1c && inx + 1 < n && (b[inx + 1] == 0x01 || b[inx + 1] == 0x02) {
            break;
        }
        inx += 1;
    }
    let mut out = ZArray::new();
    let mut found = 0;
    while inx < n {
        if b[inx] != 0x1c {
            break;
        }
        inx += 1;
        if inx + 4 >= n {
            break;
        }
        let dataset = b[inx];
        inx += 1;
        let recnum = b[inx];
        inx += 1;
        let len: usize = if b[inx] & 0x80 != 0 {
            if inx + 6 >= n {
                break;
            }
            let v = ((b[inx + 2] as usize) << 24)
                + ((b[inx + 3] as usize) << 16)
                + ((b[inx + 4] as usize) << 8)
                + b[inx + 5] as usize;
            inx += 6;
            v
        } else {
            let v = ((b[inx] as usize) << 8) | b[inx + 1] as usize;
            inx += 2;
            v
        };
        if len > n || inx + len > n {
            break;
        }
        let key = format!("{dataset}#{recnum:03}");
        let k = Key::from_bytes(key.as_bytes());
        if out.get(&k).is_none() {
            out.set(k.clone(), Zval::arr(ZArray::new()));
        }
        if let Some(mut list) = out
            .query(&k, |value| match value {
                Zval::Arr(list) => Some((**list).clone()),
                _ => None,
            })
            .flatten()
        {
            list.push(Zval::Str(ZStr::new(b[inx..inx + len].to_vec())));
            out.set(k, Zval::arr(list));
        }
        inx += len;
        found += 1;
    }
    if found == 0 {
        return Zval::Bool(false);
    }
    Zval::arr(out)
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("standard", iptcembed(
        php_param!(iptc_data: string), php_param!(filename: string),
        php_param!(spool: int = php_default!(0))
    ) -> (string|bool)),
    php_function!("standard", iptcparse(php_param!(iptc_block: string)) -> (array|false)),
];
