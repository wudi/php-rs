//! A cache of compiled PHP scripts, keyed by filename and mtime/size. An AST
//! and the op arrays built from it carry no class ids; `declare_class` clones
//! each method before assigning its request-local scope. The per-op-array
//! function caches and function statics are cleared on every hit so no state
//! from a previous request survives.
//!
//! shortcut: no eviction, upgrade if a long-lived worker parses many versions
//! of the same path.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use php_ast::Program;

use crate::compile::CompiledFile;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub mtime: u128,
    pub len: u64,
    pub short_tags: bool,
}

pub struct Compiled {
    pub prog: Rc<Program>,
    pub file: Rc<CompiledFile>,
    pub warnings: Vec<(i64, String, u32)>,
    /// The bytes `script_encoding()` scans on a cache hit, so an include does
    /// not have to read the file again just to find its `declare`s.
    pub src: Rc<[u8]>,
}

thread_local! {
    static CACHE: RefCell<HashMap<Vec<u8>, (Stamp, Rc<Compiled>)>> =
        RefCell::new(HashMap::new());
    static STUB_CACHE: RefCell<HashMap<Vec<u8>, Rc<CompiledFile>>> =
        RefCell::new(HashMap::new());
}

/// Builtin stubs are constant source strings, so their parsed/compiled form
/// can be reused by every request on a worker. The caller clones the class
/// declaration before binding request-local native methods.
pub fn compile_stub(
    code: &[u8],
    compile: impl FnOnce() -> Option<CompiledFile>,
) -> Option<Rc<CompiledFile>> {
    if let Some(cf) = STUB_CACHE.with(|c| c.borrow().get(code).cloned()) {
        return Some(cf);
    }
    let cf = Rc::new(compile()?);
    STUB_CACHE.with(|c| {
        c.borrow_mut().insert(code.to_vec(), cf.clone());
    });
    Some(cf)
}

/// Clear request-local state held inside cached op arrays. Called once from
/// `reset_thread_state`, not on each cache hit: repeated includes in one
/// request must keep their static variables.
pub fn reset_request_state() {
    CACHE.with(|c| {
        for (_, e) in c.borrow().values() {
            for f in e
                .file
                .functions
                .iter()
                .chain(e.file.classes.iter().flat_map(|c| c.methods.iter()))
            {
                f.statics.borrow_mut().clear();
            }
            for oa in std::iter::once(&e.file.main)
                .chain(e.file.functions.iter().filter_map(|f| f.op_array()))
                .chain(
                    e.file
                        .classes
                        .iter()
                        .flat_map(|c| c.methods.iter().filter_map(|m| m.op_array())),
                )
            {
                for slot in &oa.fn_cache {
                    *slot.borrow_mut() = None;
                }
            }
        }
    });
}

/// A non-file path (eval, a stream wrapper) has no stat and is never cached.
pub fn stamp(filename: &[u8], short_tags: bool) -> Option<Stamp> {
    let path = std::str::from_utf8(filename).ok()?;
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    let mtime = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(Stamp {
        mtime: mtime.as_nanos(),
        len: m.len(),
        short_tags,
    })
}

pub fn get(key: &[u8], stamp: Stamp) -> Option<Rc<Compiled>> {
    CACHE.with(|c| {
        let c = c.borrow();
        let (s, e) = c.get(key)?;
        if *s != stamp {
            return None;
        }
        Some(e.clone())
    })
}

/// The source of a cached script, when the file has not changed. An include
/// can reuse it instead of re-reading the file; `stamp` still validates the
/// mtime and size.
pub fn source(key: &[u8], short_tags: bool) -> Option<Rc<[u8]>> {
    let s = stamp(key, short_tags)?;
    get(key, s).map(|e| e.src.clone())
}

pub fn put(key: &[u8], stamp: Stamp, entry: Compiled) {
    CACHE.with(|c| {
        c.borrow_mut().insert(key.to_vec(), (stamp, Rc::new(entry)));
    });
}
