//! PECL LZF 1.7.1: `lzf_compress`, `lzf_decompress`, `lzf_optimized_for`
//! and the `lzf.compress` / `lzf.decompress` stream filters.

use crate::args::Arguments as CallArgs;
use crate::builtins::filters::{
    Brigade, Bucket, PSFS_ERR_FATAL, PSFS_FEED_ME, PSFS_FLAG_FLUSH_CLOSE, PSFS_FLAG_NORMAL,
    PSFS_PASS_ON,
};
use crate::extension::{ExtensionDefinition, FunctionDefinition};
use crate::vm::Vm;
use crate::zval::Zval;
use std::cell::RefCell;
use std::rc::Rc;

use super::common::{FALSE, or_false, string_arg, zs};
use super::lzf_codec;
use crate::builtins::ext_kit;

const LZF_MARGIN: usize = 128;
const LZF_BLOCKSIZE: usize = 1024 * 64 - 1;

pub(super) const LZF: ExtensionDefinition = ExtensionDefinition::new("lzf")
    .with_version(|| "1.7.1")
    .with_info(|_, _| {
        ext_kit::info_rows(&[
            ("lzf support", "enabled"),
            ("extension version", "1.7.1"),
            ("liblzf version", "bundled"),
            ("optimized for", "speed"),
        ])
    })
    .with_functions(FUNCTIONS);

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    lzf_compress "(string $string): string|false",
    lzf_decompress "(string $string): string|false",
    lzf_optimized_for "(): int|false",
};

fn lzf_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    or_false(compress_bytes(input.as_bytes()))
}

fn lzf_decompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    match lzf_codec::decompress(input.as_bytes(), None) {
        Some(out) => zs(out),
        None => {
            vm.warn("lzf_decompress LZF decompression failed, compressed data corrupted");
            FALSE
        }
    }
}

fn lzf_optimized_for(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(1)
}

fn compress_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let len = input.len();
    let margin = LZF_MARGIN.max(len / 25);
    let limit = len.checked_add(margin.min((u32::MAX as usize).checked_sub(len)?))?;
    lzf_codec::compress(input, limit)
}

pub struct LzfFilter {
    compress: bool,
    buf: Vec<u8>,
    pending: Vec<u8>,
}

impl LzfFilter {
    pub(crate) fn create(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("lzf.compress") {
            Some(Self {
                compress: true,
                buf: Vec::new(),
                pending: Vec::new(),
            })
        } else if name.eq_ignore_ascii_case("lzf.decompress") {
            Some(Self {
                compress: false,
                buf: Vec::new(),
                pending: Vec::new(),
            })
        } else {
            None
        }
    }

    fn emit_block(&mut self) -> Vec<u8> {
        if self.buf.is_empty() {
            return Vec::new();
        }
        let uncompressed = self.buf.len();
        let mut out = Vec::new();
        if let Some(compressed) = lzf_codec::compress(&self.buf, uncompressed) {
            out.extend_from_slice(b"ZV");
            out.push(1);
            out.push((compressed.len() >> 8) as u8);
            out.push((compressed.len() & 0xff) as u8);
            out.push((uncompressed >> 8) as u8);
            out.push((uncompressed & 0xff) as u8);
            out.extend_from_slice(&compressed);
        } else {
            out.extend_from_slice(b"ZV");
            out.push(0);
            out.push((uncompressed >> 8) as u8);
            out.push((uncompressed & 0xff) as u8);
            out.extend_from_slice(&self.buf);
        }
        self.buf.clear();
        out
    }

    fn feed_compress(&mut self, input: &[u8], finish: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = input;
        while !rest.is_empty() {
            let space = LZF_BLOCKSIZE - self.buf.len();
            let take = space.min(rest.len());
            self.buf.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.buf.len() == LZF_BLOCKSIZE {
                out.extend(self.emit_block());
            }
        }
        if finish {
            out.extend(self.emit_block());
        }
        out
    }

    fn feed_decompress(&mut self, input: &[u8]) -> Option<Vec<u8>> {
        self.pending.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            if self.pending.len() < 5 {
                break;
            }
            if &self.pending[..2] != b"ZV" {
                return None;
            }
            let kind = self.pending[2];
            if kind == 0 {
                let usize_ = ((self.pending[3] as usize) << 8) | self.pending[4] as usize;
                if self.pending.len() < 5 + usize_ {
                    break;
                }
                out.extend_from_slice(&self.pending[5..5 + usize_]);
                self.pending.drain(..5 + usize_);
            } else if kind == 1 {
                if self.pending.len() < 7 {
                    break;
                }
                let csize = ((self.pending[3] as usize) << 8) | self.pending[4] as usize;
                let usize_ = ((self.pending[5] as usize) << 8) | self.pending[6] as usize;
                if self.pending.len() < 7 + csize {
                    break;
                }
                let decoded = lzf_codec::decompress(&self.pending[7..7 + csize], Some(usize_))?;
                if decoded.len() != usize_ {
                    return None;
                }
                out.extend(decoded);
                self.pending.drain(..7 + csize);
            } else {
                return None;
            }
        }
        Some(out)
    }

    pub(super) fn run(&mut self, input: &[u8], flags: i64) -> (i64, Vec<u8>) {
        let finish = flags & PSFS_FLAG_FLUSH_CLOSE != 0 || flags != PSFS_FLAG_NORMAL;
        if self.compress {
            let out = self.feed_compress(input, finish);
            if out.is_empty() && !finish {
                (PSFS_FEED_ME, out)
            } else {
                (PSFS_PASS_ON, out)
            }
        } else {
            match self.feed_decompress(input) {
                Some(out) => {
                    if out.is_empty() && !finish {
                        (PSFS_FEED_ME, out)
                    } else if finish && !self.pending.is_empty() {
                        (PSFS_ERR_FATAL, out)
                    } else {
                        (PSFS_PASS_ON, out)
                    }
                }
                None => (PSFS_ERR_FATAL, Vec::new()),
            }
        }
    }
}

pub(crate) fn run_filter(filter: &mut LzfFilter, input: &Brigade, flags: i64) -> (i64, Brigade) {
    let mut bytes = Vec::new();
    for b in &input.buckets {
        bytes.extend_from_slice(&b.borrow().buf);
    }
    let (status, out) = filter.run(&bytes, flags);
    let mut brig = Brigade::default();
    if !out.is_empty() {
        brig.push(Rc::new(RefCell::new(Bucket { buf: out })));
    }
    (status, brig)
}
