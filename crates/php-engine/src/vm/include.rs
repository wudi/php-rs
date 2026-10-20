//! Compiling source and include/require/eval (`zend_include_or_eval`).

use std::rc::Rc;

use super::{E, Frame, Vm, fflags};
use crate::func::{Func, FuncBody};
use crate::opcode::{Op, OpArray};
use crate::zval::{ZStr, Zval};

pub enum CompileFail {
    /// parse error (message, line)
    Parse(String, u32),
    /// compile error already reported (fatal)
    Fatal,
}

impl Vm {
    /// Parse + compile `src`; declares hoisted functions/classes. Errors
    /// are reported as fatal errors (or returned for eval).
    pub fn compile_source(
        &mut self,
        src: &[u8],
        filename: &[u8],
        is_eval: bool,
    ) -> Option<Rc<OpArray>> {
        match self.compile_source_ex(src, filename, is_eval) {
            Ok(oa) => Some(oa),
            Err(CompileFail::Parse(msg, line)) => {
                if is_eval {
                    let o = self.new_exception(b"ParseError", msg.as_bytes(), 0);
                    super::errors::set_ex_prop(
                        &o,
                        super::errors::EX_FILE,
                        Zval::Str(ZStr::from_slice(filename)),
                    );
                    super::errors::set_ex_prop(&o, super::errors::EX_LINE, Zval::Long(line as i64));
                    self.throw(o);
                } else {
                    self.error_at(E::PARSE, &msg, ZStr::from_slice(filename), line);
                }
                None
            }
            Err(CompileFail::Fatal) => None,
        }
    }

    pub fn compile_source_ex(
        &mut self,
        src: &[u8],
        filename: &[u8],
        is_eval: bool,
    ) -> Result<Rc<OpArray>, CompileFail> {
        let short_tags = self.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
            !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
        });
        let prog = match php_parser::parse_with(src, short_tags) {
            Ok(p) => p,
            Err(e) => {
                return Err(CompileFail::Parse(
                    crate::builtins::parse_error::zend_message(&e, src),
                    e.line.max(1),
                ));
            }
        };
        let env = super::Env { vm: self };
        let r = crate::compile::compile(&env, &prog, filename, src, is_eval);
        match r {
            Err(e) => {
                if e.parse {
                    return Err(CompileFail::Parse(e.msg, e.line));
                }
                let fname = ZStr::from_slice(filename);
                if is_eval {
                    // compile errors in eval are fatal too
                }
                self.error_at(E::COMPILE_ERROR, &e.msg, fname, e.line);
                Err(CompileFail::Fatal)
            }
            Ok((cf, warnings)) => {
                let fname = ZStr::from_slice(filename);
                for (level, msg, line) in warnings {
                    self.error_at(level, &msg, fname.clone(), line);
                    if self.bailout {
                        return Err(CompileFail::Fatal);
                    }
                }
                for f in cf.functions {
                    self.declare_function(f);
                    if self.bailout {
                        return Err(CompileFail::Fatal);
                    }
                }
                for c in cf.classes {
                    self.declare_class(&c, true);
                    if self.bailout || self.exception.is_some() {
                        return Err(CompileFail::Fatal);
                    }
                }
                if let Some(off) = cf.main.halt_offset {
                    self.halt_offsets.insert(fname, off);
                }
                Ok(cf.main)
            }
        }
    }

    fn resolve_include_path(&self, fi: usize, path: &[u8]) -> Option<std::path::PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let p = std::ffi::OsStr::from_bytes(path);
        let pb = std::path::Path::new(p);
        if pb.is_absolute() {
            return if pb.is_file() {
                Some(pb.to_path_buf())
            } else {
                None
            };
        }
        let cwd = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&self.cwd));
        if path.starts_with(b"./") || path.starts_with(b"../") {
            let c = cwd.join(pb);
            return if c.is_file() { Some(c) } else { None };
        }
        // include_path, then the calling script's directory
        for dir in self.include_path.split(|&c| c == b':') {
            if dir.is_empty() {
                continue;
            }
            let d = std::path::Path::new(std::ffi::OsStr::from_bytes(dir));
            let base = if d.is_absolute() {
                d.to_path_buf()
            } else {
                cwd.join(d)
            };
            let c = base.join(pb);
            if c.is_file() {
                return Some(c);
            }
        }
        if let Some(oa) = self.frames.get(fi).and_then(|f| f.oa.as_ref()) {
            let f = std::path::Path::new(std::ffi::OsStr::from_bytes(&oa.filename));
            if let Some(dir) = f.parent() {
                let c = dir.join(pb);
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        let c = cwd.join(pb);
        if c.is_file() {
            return Some(c);
        }
        None
    }

    pub(crate) fn op_include_or_eval(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        let Some(arg) = self.to_zstr(&v) else { return };
        let kind = op.ext;
        let (src, fname, is_eval) = if kind == 5 {
            let (file, _) = self.current_location();
            let line = self.frames[fi].line();
            let name = format!("{}({}) : eval()'d code", file.to_string_lossy(), line);
            let mut s = b"<?php ".to_vec();
            s.extend_from_slice(&arg);
            (s, ZStr::from(name), true)
        } else {
            let fname_str = match kind {
                1 => "include",
                2 => "include_once",
                3 => "require",
                _ => "require_once",
            };
            if arg.contains(&0) {
                self.value_error(format!(
                    "{fname_str}(): Argument #1 ($filename) must not contain any null bytes"
                ));
                return;
            }
            let resolved = self.resolve_include_path(fi, &arg);
            let path = match resolved {
                Some(p) => p,
                None => {
                    let mut m = format!("{fname_str}(").into_bytes();
                    m.extend_from_slice(&arg);
                    m.extend_from_slice(b"): Failed to open stream: No such file or directory");
                    let (f, l) = self.current_location();
                    self.error_at_bytes(E::WARNING, &m, f.clone(), l);
                    if kind >= 3 {
                        let mut m = b"Failed opening required '".to_vec();
                        m.extend_from_slice(&arg);
                        m.extend_from_slice(b"' (include_path='");
                        m.extend_from_slice(&self.include_path.clone());
                        m.extend_from_slice(b"')");
                        self.throw_error_bytes("Error", &m);
                    } else {
                        let mut m = format!("{fname_str}(): Failed opening '").into_bytes();
                        m.extend_from_slice(&arg);
                        m.extend_from_slice(b"' for inclusion (include_path='");
                        m.extend_from_slice(&self.include_path.clone());
                        m.extend_from_slice(b"')");
                        self.error_at_bytes(E::WARNING, &m, f, l);
                        self.set(fi, op.result, Zval::Bool(false));
                    }
                    return;
                }
            };
            let canon = std::fs::canonicalize(&path).unwrap_or(path.clone());
            use std::os::unix::ffi::OsStrExt;
            let canon_z = ZStr::from_slice(canon.as_os_str().as_bytes());
            if (kind == 2 || kind == 4) && self.included.contains(&canon_z) {
                self.set(fi, op.result, Zval::Bool(true));
                return;
            }
            let src = match std::fs::read(&path) {
                Ok(s) => s,
                Err(_) => {
                    self.set(fi, op.result, Zval::Bool(false));
                    return;
                }
            };
            if !self.included.contains(&canon_z) {
                self.included.insert(canon_z.clone());
                self.included_order.push(canon_z.clone());
            }
            // a relative path is reported as resolved
            let shown = if path.is_absolute() {
                ZStr::from_slice(path.as_os_str().as_bytes())
            } else {
                canon_z.clone()
            };
            (src, shown, false)
        };
        let Some(oa) = self.compile_source(&src, &fname, is_eval) else {
            if self.exception.is_none() && !self.bailout {
                self.set(fi, op.result, Zval::Bool(false));
            }
            return;
        };
        // run the included code sharing the includer's variables
        let main = Rc::new(Func {
            name: ZStr::empty(),
            scope: self.frames[fi].func.scope,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let mut f = Frame::new(main, Some(oa.clone()));
        f.scope = self.frames[fi].scope.clone();
        f.called_scope = self.frames[fi].called_scope.clone();
        f.this = self.frames[fi].this.clone();
        f.flags = fflags::NESTED
            | if is_eval {
                fflags::EVAL
            } else {
                fflags::INCLUDE
            };
        for (i, name) in oa.vars.iter().enumerate() {
            if name.as_bytes() == b"this" {
                continue;
            }
            let r = self.var_ref(fi, name);
            f.slots[i] = Zval::Ref(r);
        }
        let base = self.frames.len();
        self.frames.push(f);
        self.execute(base);
        if self.exception.is_some() || self.exiting || self.bailout {
            return;
        }
        let r = std::mem::take(&mut self.nested_ret);
        // unwrap references whose only holder is the includer again
        self.unref_frame_vars(fi);
        self.set(fi, op.result, r);
    }

    /// Turn variables that became references only because of an include
    /// back into plain values.
    fn unref_frame_vars(&mut self, fi: usize) {
        for v in self.frames[fi].slots.iter_mut() {
            if let Zval::Ref(r) = v {
                if r.refcount() == 1 && !r.has_sources() {
                    let inner = r.get();
                    *v = inner;
                }
            }
        }
    }
}
