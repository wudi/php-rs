//! Offline PC attribution for profiling builds. Offsets refer to emitted
//! bytes, independent of the target's instruction width. No executable code
//! or request-local pointers are retained by the profiler.

use super::arch::Assembler;
use crate::func::Func;
use crate::opcode::OpArray;
use std::io::Write;

#[derive(Default)]
pub(super) struct Map {
    // The last region at a given offset wins. Fused spans belong to their
    // entry opcode. Subranges annotate only the instructions they cover.
    regions: Vec<(usize, &'static str, Option<usize>)>,
    spans: Vec<(usize, usize, &'static str)>,
}

impl Assembler {
    pub(super) fn region(&mut self, kind: &'static str, ip: Option<usize>) {
        let _pause = crate::mem::pause();
        self.profile.regions.push((self.byte_offset(), kind, ip));
    }

    pub(super) fn span(&mut self, start: usize, kind: &'static str) {
        let _pause = crate::mem::pause();
        self.profile.spans.push((start, self.byte_offset(), kind));
    }
}

impl Map {
    pub(super) fn publish(
        self,
        code: *const u8,
        size: usize,
        tier: &str,
        func: &Func,
        oa: &OpArray,
    ) {
        let _pause = crate::mem::pause();
        if std::env::var_os("PHPRS_JIT_MAP").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return;
        }
        let ops: Vec<_> = oa.ops.iter().map(|op| (op.code, op.line)).collect();
        let record = serde_json::json!({
            "pid": std::process::id(), "base": code as usize, "size": size,
            "tier": tier, "name": func.name.to_string_lossy(),
            "file": oa.filename.to_string_lossy(), "line": oa.line_start,
            "ops": ops, "regions": self.regions, "spans": self.spans,
        });
        // Formatting directly into unbuffered stderr issues a write per JSON
        // fragment, enough to bias the profile toward system calls.
        let line = format!("PHPRS_JIT_MAP {record}\n");
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }
}
