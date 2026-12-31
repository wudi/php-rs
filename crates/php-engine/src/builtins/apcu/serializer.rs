//! Compression codecs that other extensions offer as APCu serializers.
//!
//! APCu performs the PHP serialization itself. A codec selected through
//! `apc.serializer` only transforms the resulting bytes, and each stored
//! entry remembers the codec that produced it.

use std::sync::Mutex;

use crate::vm::Vm;

pub(crate) type Decode = fn(&[u8]) -> Option<Vec<u8>>;

#[derive(Clone, Copy)]
pub(crate) struct Codec {
    pub name: &'static str,
    pub encode: fn(&mut Vm, &[u8]) -> Option<Vec<u8>>,
    pub decode: Decode,
}

static CODECS: Mutex<Vec<Codec>> = Mutex::new(Vec::new());

fn codecs() -> std::sync::MutexGuard<'static, Vec<Codec>> {
    CODECS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(all(
    not(target_os = "wasi"),
    any(feature = "ext-zstd", feature = "ext-lz4", feature = "ext-brotli")
))]
pub(crate) fn register(codec: Codec) {
    let mut codecs = codecs();
    if !codecs.iter().any(|known| known.name == codec.name) {
        let _persistent = crate::mem::pause();
        codecs.push(codec);
    }
}

pub(super) fn active(vm: &Vm) -> Option<Codec> {
    let name = vm.ini.get(b"apc.serializer".as_slice())?.as_bytes();
    if name.is_empty() || name == b"php" || name == b"default" {
        return None;
    }
    codecs()
        .iter()
        .copied()
        .find(|codec| codec.name.as_bytes() == name)
}

pub(super) fn names() -> String {
    let mut names = String::from("php");
    for codec in codecs().iter() {
        names.push_str(", ");
        names.push_str(codec.name);
    }
    names
}
