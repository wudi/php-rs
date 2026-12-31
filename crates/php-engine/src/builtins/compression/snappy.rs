//! php-ext-snappy 0.2.3: raw Snappy block compression.

use crate::args::Arguments as CallArgs;
use crate::extension::{ExtensionDefinition, FunctionDefinition};
use crate::vm::Vm;
use crate::zval::Zval;

use super::common::{FALSE, allow_bytes, zs};
use super::snappy_codec::{DecodeError, compress, decompress};

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    snappy_compress "($data)",
    snappy_uncompress "($data)",
};

pub(super) const SNAPPY: ExtensionDefinition = ExtensionDefinition::new("snappy")
    .with_version(|| "0.2.3")
    .with_info(|vm, _| {
        super::common::info_rows(vm, "snappy", &[
            ("Snappy support", "enabled"),
            ("Extension Version", "0.2.3"),
            ("APCu serializer support", "not built"),
        ])
    })
    .with_functions(FUNCTIONS)
    .with_process_init(|_| {
        #[cfg(feature = "ext-apcu")]
        super::common::register_apcu_codec(
            "snappy",
            |_, plain| compress(plain),
            |bytes| decompress(bytes, allow_bytes).ok(),
        );
        Ok(crate::extension::ProcessData::new(|| ()))
    });

fn snappy_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Str(input) = super::super::arg(args, 0) else {
        vm.warn("snappy_compress : expects parameter to be string.");
        return FALSE;
    };
    match compress(&input) {
        Some(out) => zs(out),
        None => {
            vm.warn("snappy_compress : data error");
            FALSE
        }
    }
}

fn snappy_uncompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Str(input) = super::super::arg(args, 0) else {
        vm.warn("snappy_uncompress : expects parameter to be string.");
        return FALSE;
    };
    let message = match decompress(&input, allow_bytes) {
        Ok(out) => return zs(out),
        Err(DecodeError::Length) => "snappy_uncompress : output length error",
        Err(DecodeError::Memory) => "snappy_uncompress : memory error",
        Err(DecodeError::Data) => "snappy_uncompress : data error",
    };
    vm.warn(message);
    FALSE
}
