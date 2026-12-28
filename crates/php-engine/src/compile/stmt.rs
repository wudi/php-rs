//! Statements (`compile_stmt` and friends).

use php_ast::{Expr, ExprKind, Name, NameKind, Stmt, StmtKind, UnaryOp, UseKind};
use smallvec::SmallVec;

use super::{
    BrkCont, CResult, Compiler, FnKind, JumpCheck, LabelInfo, LoopJumps, LoopVar, SEEN_CLASS,
    SEEN_CONST, SEEN_FUNCTION, err, throw_err,
};
use crate::opcode::{Opcode, Operand, TryCatch, path_base};
use crate::zval::{ZStr, Zval};

/// `is_unticked_stmt`: statements that get no TICKS after them.
fn is_unticked_stmt(k: &StmtKind) -> bool {
    matches!(
        k,
        StmtKind::Block(_)
            | StmtKind::Label(_)
            | StmtKind::Const(_)
            | StmtKind::Use(_)
            | StmtKind::Function(_)
            | StmtKind::Class(_)
    )
}

/// DoFcall ext flag: result unused (for #[\NoDiscard]).
pub const RESULT_UNUSED: u32 = 1;
/// BindStatic ext mode bits (low bits = static index)
pub const STATIC_INIT_OR_JMP: u32 = 1 << 30;
pub const STATIC_ASSIGN_INIT: u32 = 1 << 29;
/// BindStatic: bind the CV by reference to the static slot (plain `static`, `use (&$x)`)
pub const STATIC_BIND_REF: u32 = 1 << 27;
/// BindStatic: implicit arrow-fn bind (no warning when unset)
pub const STATIC_BIND_IMPLICIT: u32 = 1 << 28;
pub const STATIC_IDX_MASK: u32 = (1 << 27) - 1;

impl<'e> Compiler<'e> {
    pub(crate) fn compile_top_stmts(&mut self, stmts: &[Stmt]) -> CResult<()> {
        let mut first = true;
        // `declare(encoding)` is stricter than the other first-statement
        // checks: `is_first_statement` for it disallows a NULL statement
        let mut encoding_first = true;
        for s in stmts.iter() {
            let was_first = first;
            self.encoding_first = encoding_first;
            first &= matches!(s.kind, StmtKind::Declare(..) | StmtKind::Nop);
            encoding_first &= matches!(s.kind, StmtKind::Declare(..));
            if let StmtKind::Namespace { name, body } = &s.kind {
                // A namespace before `declare(strict_types)` makes the declare
                // not the first statement (`is_first_statement`).
                self.seen_non_declare = true;
                self.compile_namespace(name.as_ref(), body.as_deref(), s.line, was_first)?;
            } else {
                self.compile_top_stmt(s)?;
                // `verify_namespace`, after every top statement except a
                // namespace, __halt_compiler, or a NULL statement (`;`, `?>`)
                if !matches!(s.kind, StmtKind::HaltCompiler(_) | StmtKind::Nop)
                    && self.has_bracketed
                    && !self.in_namespace
                {
                    return err("No code may exist outside of namespace {}", s.line);
                }
                if matches!(s.kind, StmtKind::HaltCompiler(_)) {
                    break;
                }
            }
        }
        Ok(())
    }

    fn compile_top_stmt(&mut self, s: &Stmt) -> CResult<()> {
        self.line = s.line;
        // only a top-level `declare` may consume the flag; a function or class
        // that happens to be the first statement must not leak it into its body
        if !matches!(s.kind, StmtKind::Declare(..)) {
            self.encoding_first = false;
        }
        match &s.kind {
            StmtKind::Function(f) => {
                self.seen_non_declare = true;
                let func = self.compile_func_decl(f, s.line, true)?;
                let lc = func.name.to_ascii_lowercase().to_vec();
                let prev = self
                    .declared_fns
                    .iter()
                    .find(|(f, _)| *f == lc)
                    .map(|(_, l)| *l);
                if prev.is_none()
                    && self
                        .env
                        .is_preloaded_function(&lc, self.filename.as_bytes(), s.line)
                {
                    return Ok(());
                }
                if self.env.function_exists(&lc) || prev.is_some() {
                    // do_bind_function_error: a user function reports where it
                    // was declared; a built-in or other table entry does not
                    let loc = match prev {
                        Some(pl) => Some((self.filename.clone(), pl)),
                        None => self.env.function_location(&lc),
                    };
                    let msg = match loc {
                        Some((file, pl)) => format!(
                            "Cannot redeclare function {}() (previously declared in {}:{})",
                            func.name.to_string_lossy(),
                            file.to_string_lossy(),
                            pl
                        ),
                        None => format!(
                            "Cannot redeclare function {}()",
                            func.name.to_string_lossy()
                        ),
                    };
                    return err(msg, s.line);
                }
                self.declared_fns.push((lc, s.line));
                self.hoisted_fns.push(func);
                Ok(())
            }
            StmtKind::Class(c) => {
                self.seen_non_declare = true;
                self.compile_class_decl(c, true).map(|_| ())
            }
            StmtKind::Namespace { name, body } => {
                self.compile_namespace(name.as_ref(), body.as_deref(), s.line, false)
            }
            StmtKind::Block(b) if false => self.compile_top_stmts(b),
            // `compile_stmt` also handles top-level statements
            _ => self.compile_stmt(s),
        }
    }

    /// `emit_tick`, including its "no two TICKS in a row" guard.
    fn emit_tick(&mut self) {
        if self
            .cur()
            .ops
            .last()
            .is_some_and(|o| o.code == Opcode::Ticks)
        {
            return;
        }
        let ext = self.ticks as u32;
        self.emit_ext(
            Opcode::Ticks,
            Operand::Unused,
            Operand::Unused,
            Operand::Unused,
            ext,
        );
    }

    fn compile_namespace(
        &mut self,
        name: Option<&Name>,
        body: Option<&[Stmt]>,
        line: u32,
        first: bool,
    ) -> CResult<()> {
        let with_bracket = body.is_some();
        // `compile_namespace`: mixed syntax and nesting are decided from
        // the file context, before anything else
        if !self.has_bracketed {
            if self.in_namespace && with_bracket {
                return err(
                    "Cannot mix bracketed namespace declarations with unbracketed namespace declarations",
                    line,
                );
            }
        } else if !with_bracket {
            return err(
                "Cannot mix bracketed namespace declarations with unbracketed namespace declarations",
                line,
            );
        } else if self.in_namespace {
            return err("Namespace declarations cannot be nested", line);
        }
        let is_first_namespace =
            (!with_bracket && !self.in_namespace) || (with_bracket && !self.has_bracketed);
        if is_first_namespace && !first {
            return err(
                "Namespace declaration statement has to be the very first statement or after any declare call in the script",
                line,
            );
        }
        if let Some(n) = name {
            let lc = n.text.to_ascii_lowercase();
            if lc == b"namespace" || lc.starts_with(b"namespace\\") {
                return err(
                    format!(
                        "Cannot use '{}' as namespace name",
                        String::from_utf8_lossy(&n.text)
                    ),
                    line,
                );
            }
        }
        self.ns = name.map(|n| ZStr::from_slice(&n.text));
        self.use_class.clear();
        self.use_fn.clear();
        self.use_const.clear();
        self.seen_symbols.clear();
        self.in_namespace = true;
        self.has_bracketed |= with_bracket;
        if let Some(b) = body {
            self.stmt_depth += 1;
            let r = (|| {
                for s in b {
                    self.compile_top_stmt(s)?;
                    if matches!(s.kind, StmtKind::HaltCompiler(_)) {
                        break;
                    }
                }
                Ok(())
            })();
            self.stmt_depth -= 1;
            r?;
            // `end_namespace`
            self.ns = None;
            self.use_class.clear();
            self.use_fn.clear();
            self.use_const.clear();
            self.seen_symbols.clear();
            self.in_namespace = false;
        }
        Ok(())
    }

    pub(crate) fn compile_stmts(&mut self, stmts: &[Stmt]) -> CResult<()> {
        for s in stmts {
            self.compile_stmt(s)?;
        }
        Ok(())
    }

    pub(crate) fn compile_stmt(&mut self, s: &Stmt) -> CResult<()> {
        // only the file's statement list sets this back
        let first = std::mem::replace(&mut self.encoding_first, false);
        self.line = s.line;
        // a declare or a nop may precede declare(strict_types); anything else
        // may not (is_first_statement, allow_nop = true)
        if !matches!(s.kind, StmtKind::Declare(..) | StmtKind::Nop) {
            self.seen_non_declare = true;
        }
        self.inner_stmts += 1;
        let r = self.compile_stmt_inner(s, first);
        self.inner_stmts -= 1;
        r?;
        // `compile_stmt` tail: one TICKS per ticked statement
        if self.ticks > 0 && !is_unticked_stmt(&s.kind) {
            self.emit_tick();
        }
        Ok(())
    }

    fn compile_stmt_inner(&mut self, s: &Stmt, first: bool) -> CResult<()> {
        match &s.kind {
            StmtKind::Expr(e) => self.compile_expr_stmt(e),
            StmtKind::Echo(es) => {
                for e in es {
                    self.line = e.line;
                    let v = self.compile_expr(e)?;
                    self.emit(Opcode::Echo, v, Operand::Unused, Operand::Unused);
                }
                Ok(())
            }
            StmtKind::InlineHtml(h) => {
                if !h.is_empty() {
                    let l = self.lit_str(h);
                    self.emit(Opcode::Echo, l, Operand::Unused, Operand::Unused);
                }
                Ok(())
            }
            StmtKind::Block(b) => self.compile_stmts(b),
            StmtKind::If {
                branches,
                else_body,
            } => self.compile_if(branches, else_body.as_deref()),
            StmtKind::While(cond, body) => self.compile_while(cond, body),
            StmtKind::DoWhile(body, cond) => self.compile_do_while(body, cond),
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => self.compile_for(init, cond, step, body),
            StmtKind::Foreach {
                subject,
                key,
                key_by_ref,
                value,
                by_ref,
                body,
            } => self.compile_foreach(subject, key.as_ref(), *key_by_ref, value, *by_ref, body),
            StmtKind::Switch(subject, cases) => self.compile_switch(subject, cases),
            StmtKind::Break(n) => self.compile_break_continue(true, n.as_ref(), s.line),
            StmtKind::Continue(n) => self.compile_break_continue(false, n.as_ref(), s.line),
            StmtKind::Return(e) => self.compile_return(e.as_ref(), s.line),
            StmtKind::Global(vars) => self.compile_global(vars),
            StmtKind::Static(vars) => self.compile_static(vars),
            StmtKind::Unset(vars) => {
                for v in vars {
                    self.line = v.line;
                    self.compile_unset(v)?;
                }
                Ok(())
            }
            StmtKind::Try {
                body,
                catches,
                finally,
            } => self.compile_try(body, catches, finally.as_deref(), s.line),
            StmtKind::Declare(items, body) => {
                self.compile_declare(items, body.as_deref(), s.line, first)
            }
            StmtKind::Goto(label) => {
                // compile_goto: emit the unwind ops, then the JMP. Both
                // the jump target and which unwind ops it needs are decided in
                // pass two (resolve_goto_label).
                let unwind_start = self.next_op();
                let n = self.cur().loop_vars.len() + 1;
                self.handle_loops_and_finally(n, None);
                let at = self.emit(
                    Opcode::Jmp,
                    Operand::Unused,
                    Operand::Unused,
                    Operand::Unused,
                );
                let brk_cont = self.cur().cur_brk;
                self.cur().jumps.push(JumpCheck::Goto {
                    op: at,
                    label: ZStr::from_slice(label),
                    brk_cont,
                    unwind_start,
                });
                Ok(())
            }
            StmtKind::Label(label) => {
                let z = ZStr::from_slice(label);
                if self.cur().labels.contains_key(&z) {
                    return err(
                        format!("Label '{}' already defined", String::from_utf8_lossy(label)),
                        s.line,
                    );
                }
                let at = self.next_op();
                let brk_cont = self.cur().cur_brk;
                let info = LabelInfo { op: at, brk_cont };
                self.cur().last_label = Some(info);
                self.cur().labels.insert(z, info);
                Ok(())
            }
            StmtKind::Function(f) => {
                let func = self.compile_func_decl(f, s.line, false)?;
                let f = self.cur();
                f.funcs.push(func);
                let idx = (f.funcs.len() - 1) as u32;
                self.emit_ext(
                    Opcode::DeclareFunction,
                    Operand::Unused,
                    Operand::Unused,
                    Operand::Unused,
                    idx,
                );
                Ok(())
            }
            StmtKind::Class(c) => self.compile_class_decl(c, false).map(|_| ()),
            StmtKind::Const(items) => {
                // `compile_const_decl`: one attribute list per declaration
                if items.len() > 1 && !items[0].attrs.is_empty() {
                    return err(
                        "Cannot apply attributes to multiple constants at once",
                        items[0].value.line,
                    );
                }
                for it in items {
                    let name = String::from_utf8_lossy(&it.name).into_owned();
                    if name.eq_ignore_ascii_case("__COMPILER_HALT_OFFSET__") {
                        return err(
                            "Cannot redeclare constant '__COMPILER_HALT_OFFSET__'",
                            s.line,
                        );
                    }
                    let lc = name.to_ascii_lowercase();
                    // `get_special_const`: `true`/`false`/`null` are
                    // reserved in every namespace
                    if lc == "true" || lc == "false" || lc == "null" {
                        return err(format!("Cannot redeclare constant '{name}'"), s.line);
                    }
                    let full = self.join_ns_pub(&it.name);
                    // `FC(imports_const)`: the unqualified name may not clash
                    // with an import of a different constant
                    if let Some(imported) = self.use_const.get(&it.name)
                        && imported.as_bytes() != full.as_bytes()
                    {
                        return err(
                            format!(
                                "Cannot declare const {} because the name is already in use",
                                full.to_string_lossy()
                            ),
                            s.line,
                        );
                    }
                    self.register_seen_symbol(full.as_bytes(), SEEN_CONST);
                    let ce = self.compile_const_expr(&it.value)?;
                    let n = self.lit(Zval::Str(full));
                    let idx = self.add_cexpr(ce);
                    let attrs = self.compile_attrs(
                        &it.attrs,
                        crate::builtins::reflection::target::CONST,
                        it.value.line,
                    )?;
                    self.cur().const_attrs.push(attrs);
                    let ai = (self.cur().const_attrs.len() - 1) as u32;
                    let at = self.emit_ext(
                        Opcode::DeclareConst,
                        n,
                        Operand::Unused,
                        Operand::Unused,
                        idx,
                    );
                    // `const_attrs` index (DeclareConst has no jump target)
                    self.cur().ops[at].jmp = ai;
                }
                Ok(())
            }
            StmtKind::Namespace { name, body } => {
                self.compile_namespace(name.as_ref(), body.as_deref(), s.line, false)
            }
            StmtKind::Use(items) => self.compile_use(items, s.line),
            StmtKind::HaltCompiler(off) => {
                if self.stmt_depth > 0 || self.fns.len() > 1 || self.inner_stmts > 1 {
                    // the parser throws CompileError, reported with no backtrace
                    return throw_err(
                        "__HALT_COMPILER() can only be used from the outermost scope",
                        s.line,
                    );
                }
                self.halt_offset = Some(*off);
                Ok(())
            }
            StmtKind::Nop => Ok(()),
        }
    }

    pub(crate) fn join_ns_pub(&self, rest: &[u8]) -> ZStr {
        match &self.ns {
            Some(ns) => {
                let mut v = ns.to_vec();
                v.push(b'\\');
                v.extend_from_slice(rest);
                ZStr::new(v)
            }
            None => ZStr::from_slice(rest),
        }
    }

    /// `compile_use`'s `ns_name`: the alias qualified by the current
    /// namespace, lowercased.
    fn seen_check_name(&self, alias: &[u8]) -> Vec<u8> {
        match &self.ns {
            Some(ns) => {
                let mut v = ns.as_bytes().to_ascii_lowercase();
                v.push(b'\\');
                v.extend_from_slice(alias);
                v
            }
            None => alias.to_vec(),
        }
    }

    fn compile_use(&mut self, items: &[php_ast::UseItem], line: u32) -> CResult<()> {
        for it in items {
            // `compile_use` stores the name exactly as the lexeme carries
            // it (no leading `\` for T_NAME_FULLY_QUALIFIED) and never prefixes
            // the current namespace; resolution happens at each use site.
            let full = ZStr::from_slice(&it.name.text);
            let alias: Vec<u8> = match &it.alias {
                Some(a) => a.clone(),
                None => match it.name.text.iter().rposition(|&c| c == b'\\') {
                    Some(p) => it.name.text[p + 1..].to_vec(),
                    None => it.name.text.clone(),
                },
            };
            match it.kind {
                UseKind::Class => {
                    let lc = alias.to_ascii_lowercase();
                    // `do_use`: the alias itself must not be a reserved
                    // type name, whether or not one was written explicitly.
                    if crate::compile::RESERVED_CLASS_NAMES
                        .iter()
                        .any(|r| r.as_bytes() == lc.as_slice())
                        || Self::is_special_class(&lc)
                        || lc == b"parent"
                    {
                        return err(
                            format!(
                                "Cannot use {} as {} because '{}' is a special class name",
                                String::from_utf8_lossy(&it.name.text),
                                String::from_utf8_lossy(&alias),
                                String::from_utf8_lossy(&alias)
                            ),
                            line,
                        );
                    }
                    if !it.name.text.contains(&b'\\') && self.ns.is_none() && it.alias.is_none() {
                        self.compile_warning(
                            2,
                            format!(
                                "The use statement with non-compound name '{}' has no effect",
                                String::from_utf8_lossy(&it.name.text)
                            ),
                            line,
                        );
                    }
                    let check_name = self.seen_check_name(&lc);
                    if self.have_seen_symbol(&check_name, SEEN_CLASS) {
                        self.check_already_in_use(
                            SEEN_CLASS,
                            &it.name.text,
                            &alias,
                            &check_name,
                            line,
                        )?;
                    }
                    if self.use_class.contains_key(&lc) {
                        return err(
                            format!(
                                "Cannot use {} as {} because the name is already in use",
                                String::from_utf8_lossy(&it.name.text),
                                String::from_utf8_lossy(&alias)
                            ),
                            line,
                        );
                    }
                    self.use_class.insert(lc, full.clone());
                }
                UseKind::Function => {
                    if !it.name.text.contains(&b'\\') && self.ns.is_none() && it.alias.is_none() {
                        self.compile_warning(
                            2,
                            format!(
                                "The use statement with non-compound name '{}' has no effect",
                                String::from_utf8_lossy(&it.name.text)
                            ),
                            line,
                        );
                    }
                    let lc = alias.to_ascii_lowercase();
                    let check_name = self.seen_check_name(&lc);
                    if self.have_seen_symbol(&check_name, SEEN_FUNCTION) {
                        self.check_already_in_use(
                            SEEN_FUNCTION,
                            &it.name.text,
                            &alias,
                            &check_name,
                            line,
                        )?;
                    }
                    if self.use_fn.contains_key(&lc) {
                        return err(
                            format!(
                                "Cannot use function {} as {} because the name is already in use",
                                String::from_utf8_lossy(&it.name.text),
                                String::from_utf8_lossy(&alias)
                            ),
                            line,
                        );
                    }
                    self.use_fn.insert(lc, full.clone());
                }
                UseKind::Const => {
                    // constants stay case-sensitive in the import table
                    let check_name = self.seen_check_name(&alias);
                    if self.have_seen_symbol(&check_name, SEEN_CONST) {
                        self.check_already_in_use(
                            SEEN_CONST,
                            &it.name.text,
                            &alias,
                            &check_name,
                            line,
                        )?;
                    }
                    if self.use_const.contains_key(&alias) {
                        return err(
                            format!(
                                "Cannot use const {} as {} because the name is already in use",
                                String::from_utf8_lossy(&it.name.text),
                                String::from_utf8_lossy(&alias)
                            ),
                            line,
                        );
                    }
                    self.use_const.insert(alias, full.clone());
                }
            }
        }
        Ok(())
    }

    fn compile_declare(
        &mut self,
        items: &[php_ast::ConstItem],
        body: Option<&[Stmt]>,
        line: u32,
        first: bool,
    ) -> CResult<()> {
        // `compile_declare`: FC(declarables) is saved, restored after a body
        let orig_ticks = self.ticks;
        for it in items {
            let name = it.name.to_ascii_lowercase();
            match name.as_slice() {
                b"strict_types" => {
                    if self.seen_non_declare || self.fns.len() > 1 || self.stmt_depth > 0 {
                        return err(
                            "strict_types declaration must be the very first statement in the script",
                            line,
                        );
                    }
                    if body.is_some() {
                        return err("strict_types declaration must not use block mode", line);
                    }
                    match &it.value.kind {
                        ExprKind::Int(0) => self.strict_types = false,
                        ExprKind::Int(1) => self.strict_types = true,
                        _ => {
                            return err(
                                "strict_types declaration must have 0 or 1 as its value",
                                line,
                            );
                        }
                    }
                }
                b"ticks" => {
                    if !matches!(it.value.kind, ExprKind::Int(_)) {
                        return err("declare(ticks) value must be a literal", line);
                    }
                    if let ExprKind::Int(n) = it.value.kind {
                        self.ticks = n;
                    }
                }
                b"encoding" => {
                    // the value check and the disabled multibyte support warning
                    // both happen while parsing (script_encoding)
                    if !first {
                        return err(
                            "Encoding declaration pragma must be the very first statement in the script",
                            line,
                        );
                    }
                }
                _ => {
                    self.compile_warning(
                        128,
                        format!(
                            "Unsupported declare '{}'",
                            String::from_utf8_lossy(&it.name)
                        ),
                        line,
                    );
                }
            }
        }
        if let Some(b) = body {
            self.compile_stmts(b)?;
            self.ticks = orig_ticks;
        }
        Ok(())
    }

    pub(crate) fn compile_expr_stmt(&mut self, e: &Expr) -> CResult<()> {
        self.line = e.line;
        let r = self.compile_expr_ex(e, true)?;
        self.free_result(r);
        Ok(())
    }

    /// Discard an expression result (`do_free`).
    pub(crate) fn free_result(&mut self, r: Operand) {
        if let Operand::Tmp(_) = r {
            // a call whose result is unused: drop the result operand
            let f = self.cur();
            if let Some(last) = f.ops.last_mut() {
                if last.result == r && matches!(last.code, Opcode::DoFcall) {
                    last.result = Operand::Unused;
                    last.ext |= RESULT_UNUSED;
                    return;
                }
                if last.result == r
                    && matches!(
                        last.code,
                        Opcode::Assign
                            | Opcode::AssignDim
                            | Opcode::AssignObj
                            | Opcode::AssignStaticProp
                            | Opcode::AssignOp
                            | Opcode::AssignDimOp
                            | Opcode::AssignObjOp
                            | Opcode::AssignStaticPropOp
                            | Opcode::AssignRef
                            | Opcode::PreInc
                            | Opcode::PreDec
                            | Opcode::PostInc
                            | Opcode::PostDec
                            | Opcode::PreIncObj
                            | Opcode::PreDecObj
                            | Opcode::PostIncObj
                            | Opcode::PostDecObj
                            | Opcode::PreIncStaticProp
                            | Opcode::PreDecStaticProp
                            | Opcode::PostIncStaticProp
                            | Opcode::PostDecStaticProp
                            | Opcode::IncDecDim
                            | Opcode::QmAssign
                    )
                {
                    last.result = Operand::Unused;
                    return;
                }
                // AssignDim/AssignObj are followed by OpData
                if matches!(last.code, Opcode::OpData) {
                    let n = f.ops.len();
                    if n >= 2 && f.ops[n - 2].result == r {
                        f.ops[n - 2].result = Operand::Unused;
                        return;
                    }
                }
            }
            self.emit(Opcode::Free, r, Operand::Unused, Operand::Unused);
        }
    }

    /// Emit only the edges that leave the condition. The other outcome
    /// falls through, so no boolean result has to survive a branch.
    fn condition_jumps(&mut self, cond: &Expr, jump_if: bool) -> CResult<SmallVec<[usize; 4]>> {
        let mut jumps = SmallVec::new();
        self.emit_condition(cond, jump_if, &mut jumps)?;
        Ok(jumps)
    }

    fn emit_condition(
        &mut self,
        cond: &Expr,
        jump_if: bool,
        jumps: &mut SmallVec<[usize; 4]>,
    ) -> CResult<()> {
        match &cond.kind {
            ExprKind::Parenthesized(inner) => self.emit_condition(inner, jump_if, jumps),
            ExprKind::Unary(UnaryOp::BoolNot, inner) => self.emit_condition(inner, !jump_if, jumps),
            ExprKind::And(left, right) | ExprKind::Or(left, right) => {
                let decisive = matches!(cond.kind, ExprKind::Or(..));
                // Match value compilation: an unreachable right operand
                // must not declare classes or issue compile diagnostics.
                if let Some(value) = Self::literal_value(left) {
                    if crate::vm::ops::truthy(&value) != decisive {
                        return self.emit_condition(right, jump_if, jumps);
                    }
                    if decisive == jump_if {
                        self.line = cond.line;
                        jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
                    }
                    return Ok(());
                }
                if decisive == jump_if {
                    self.emit_condition(left, jump_if, jumps)?;
                    self.emit_condition(right, jump_if, jumps)
                } else {
                    // A decisive left operand skips the right side and
                    // rejoins the fallthrough path of this subexpression.
                    let skip = self.condition_jumps(left, decisive)?;
                    self.emit_condition(right, jump_if, jumps)?;
                    for edge in skip {
                        self.patch_to_here(edge);
                    }
                    Ok(())
                }
            }
            _ => {
                let value = self.compile_expr(cond)?;
                let branch = if jump_if { Opcode::JmpNz } else { Opcode::JmpZ };
                jumps.push(self.emit_jmp(branch, value));
                Ok(())
            }
        }
    }

    fn compile_if(
        &mut self,
        branches: &[php_ast::IfBranch],
        else_body: Option<&[Stmt]>,
    ) -> CResult<()> {
        let mut end_jumps = Vec::new();
        for (i, b) in branches.iter().enumerate() {
            self.line = b.cond.line;
            let exits = self.condition_jumps(&b.cond, false)?;
            self.compile_stmts(&b.body)?;
            if i + 1 < branches.len() || else_body.is_some() {
                end_jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
            }
            for edge in exits {
                self.patch_to_here(edge);
            }
        }
        if let Some(e) = else_body {
            self.compile_stmts(e)?;
        }
        for j in end_jumps {
            self.patch_to_here(j);
        }
        Ok(())
    }

    pub(crate) fn begin_loop(&mut self, var: LoopVar) {
        let f = self.cur();
        // begin_loop: only a loop with a freeable var records a start op
        let start = if matches!(var, LoopVar::Plain | LoopVar::Switch(None)) {
            -1
        } else {
            f.ops.len() as i64
        };
        let index = f.brk_cont.len() as i64;
        let parent = f.cur_brk;
        f.brk_cont.push(BrkCont { parent, start });
        f.cur_brk = index;
        f.loop_vars.push(var);
        f.loops.push(LoopJumps {
            parent,
            ..Default::default()
        });
    }

    /// Close a loop: patch breaks to `brk_target` and continues to `cont_target`.
    pub(crate) fn end_loop(&mut self, cont_target: usize, brk_target: usize) {
        let f = self.cur();
        f.loop_vars.pop();
        let l = f.loops.pop().unwrap();
        f.cur_brk = l.parent;
        for j in l.brk {
            f.ops[j].jmp = brk_target as u32;
        }
        for j in l.cont {
            f.ops[j].jmp = cont_target as u32;
        }
    }

    fn compile_while(&mut self, cond: &Expr, body: &[Stmt]) -> CResult<()> {
        let jmp_cond = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        self.begin_loop(LoopVar::Plain);
        let body_start = self.next_op();
        self.compile_stmts(body)?;
        let cond_start = self.next_op();
        self.patch_jmp(jmp_cond, cond_start);
        self.line = cond.line;
        for edge in self.condition_jumps(cond, true)? {
            self.patch_jmp(edge, body_start);
        }
        let end = self.next_op();
        self.end_loop(cond_start, end);
        Ok(())
    }

    fn compile_do_while(&mut self, body: &[Stmt], cond: &Expr) -> CResult<()> {
        self.begin_loop(LoopVar::Plain);
        let body_start = self.next_op();
        self.compile_stmts(body)?;
        let cond_start = self.next_op();
        self.line = cond.line;
        for edge in self.condition_jumps(cond, true)? {
            self.patch_jmp(edge, body_start);
        }
        let end = self.next_op();
        self.end_loop(cond_start, end);
        Ok(())
    }

    fn compile_expr_list_free(&mut self, es: &[Expr]) -> CResult<()> {
        for e in es {
            self.compile_expr_stmt(e)?;
        }
        Ok(())
    }

    fn compile_for(
        &mut self,
        init: &[Expr],
        cond: &[Expr],
        step: &[Expr],
        body: &[Stmt],
    ) -> CResult<()> {
        self.compile_expr_list_free(init)?;
        let jmp_cond = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        self.begin_loop(LoopVar::Plain);
        let body_start = self.next_op();
        self.compile_stmts(body)?;
        let step_start = self.next_op();
        self.compile_expr_list_free(step)?;
        let cond_start = self.next_op();
        self.patch_jmp(jmp_cond, cond_start);
        if cond.is_empty() {
            let j = self.emit_jmp(Opcode::Jmp, Operand::Unused);
            self.patch_jmp(j, body_start);
        } else {
            for (i, c) in cond.iter().enumerate() {
                self.line = c.line;
                if i + 1 < cond.len() {
                    self.compile_expr_stmt(c)?;
                } else {
                    for edge in self.condition_jumps(c, true)? {
                        self.patch_jmp(edge, body_start);
                    }
                }
            }
        }
        let end = self.next_op();
        self.end_loop(step_start, end);
        Ok(())
    }

    fn compile_foreach(
        &mut self,
        subject: &Expr,
        key: Option<&Expr>,
        key_by_ref: bool,
        value: &Expr,
        by_ref: bool,
        body: &[Stmt],
    ) -> CResult<()> {
        if key_by_ref {
            return err("Key element cannot be a reference", self.line);
        }
        if let Some(k) = key {
            if matches!(k.kind, ExprKind::Array(..)) {
                return err("Cannot use list as key element", k.line);
            }
            if matches!(&k.kind, ExprKind::Var(n) if n == b"this") {
                return err("Cannot re-assign $this", k.line);
            }
        }
        if matches!(&value.kind, ExprKind::Var(n) if n == b"this") {
            return err("Cannot re-assign $this", value.line);
        }
        // `emit_assign_znode` / `emit_assign_ref_znode` write to the
        // value, and `ensure_writable_variable` rejects `$GLOBALS`
        if Self::is_globals_var(value) {
            return err(
                "$GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax",
                value.line,
            );
        }
        // `compile_foreach`: `[&$a]` as the value makes the iteration
        // by-reference even without `foreach ($x as &$v)`
        let by_ref = by_ref
            || matches!(&value.kind, ExprKind::Array(_, items) if Self::list_has_refs(items));
        if by_ref && matches!(value.kind, ExprKind::Array(..)) {
            // [&$a] = ... is allowed via list items; plain list with & on foreach is
            // compiled as by-ref fetch + list assign
        }
        self.line = subject.line;
        let reset = self.new_tmp();
        // a nullsafe subject is read, then the by-ref iterator runs on that
        // temporary (`foreach ($foo?->bar as &$v)` is FETCH_OBJ_R + FE_RESET_RW)
        let is_var = Self::is_variable(subject) && !Self::contains_nullsafe(subject);
        if by_ref && is_var {
            let r = self.compile_fetch_ref(subject)?;
            self.emit(Opcode::FeResetRw, r, Operand::Unused, reset);
        } else {
            let s = self.compile_expr(subject)?;
            self.emit(
                if by_ref {
                    Opcode::FeResetRw
                } else {
                    Opcode::FeResetR
                },
                s,
                Operand::Unused,
                reset,
            );
        }
        let reset_op = self.next_op() - 1;
        self.begin_loop(LoopVar::Foreach(match reset {
            Operand::Tmp(t) => t,
            _ => unreachable!(),
        }));
        let fetch_at = self.next_op();
        self.line = value.line;
        let simple_cv = match &value.kind {
            ExprKind::Var(n) if n != b"this" => Some(self.var_read(n, value.line)),
            _ => None,
        };
        let key_tmp = if key.is_some() {
            self.new_tmp()
        } else {
            Operand::Unused
        };
        let fetch_code = if by_ref {
            Opcode::FeFetchRw
        } else {
            Opcode::FeFetchR
        };
        match simple_cv {
            Some(cv) => {
                self.emit(fetch_code, reset, Operand::Cv(cv), key_tmp);
            }
            None => {
                let vt = self.new_tmp();
                self.emit(fetch_code, reset, vt, key_tmp);
                if let ExprKind::Array(syntax, items) = &value.kind {
                    // `compile_list_assign(NULL, ...)` frees the fetched
                    // value; by-ref elements are fetched as references on
                    // their own (`propagate_list_refs`)
                    self.compile_list_assign(items, vt, value.line, *syntax)?;
                    self.emit(Opcode::Free, vt, Operand::Unused, Operand::Unused);
                } else if by_ref {
                    self.compile_assign_ref_from_tmp(value, vt)?;
                } else {
                    self.compile_assign_from_operand(value, vt)?;
                }
            }
        }
        if let Some(k) = key {
            self.compile_assign_from_operand(k, key_tmp)?;
        }
        self.compile_stmts(body)?;
        let j = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        self.patch_jmp(j, fetch_at);
        let end = self.next_op();
        self.patch_jmp(reset_op, end);
        self.patch_jmp(fetch_at, end);
        self.end_loop(fetch_at, end);
        self.emit(Opcode::FeFree, reset, Operand::Unused, Operand::Unused);
        Ok(())
    }

    fn compile_switch(&mut self, subject: &Expr, cases: &[php_ast::SwitchCase]) -> CResult<()> {
        let subj = self.compile_expr(subject)?;
        if let Some(second) = cases.iter().filter(|c| c.cond.is_none()).nth(1) {
            return err(
                "Switch statements may only contain one default clause",
                second.line,
            );
        }
        self.begin_loop(LoopVar::Switch(match subj {
            Operand::Tmp(t) => Some(t),
            _ => None,
        }));
        self.cur().loops.last_mut().unwrap().is_switch = true;
        // A constant boolean subject tests each label as a condition
        // (compile.c:6365). Unlike loose equality this diagnoses NAN.
        let (branch, case_result) = if let Operand::Const(i) = subj
            && let Zval::Bool(expected) = self.cur().literals[i as usize]
        {
            (
                if expected {
                    Opcode::JmpNz
                } else {
                    Opcode::JmpZ
                },
                None,
            )
        } else {
            // Ordinary comparisons share a temporary distinct from the subject.
            (Opcode::JmpNz, Some(self.new_tmp()))
        };
        let mut case_jumps = Vec::new();
        for c in cases {
            if c.semicolon {
                self.line = c.line;
                self.compile_warning(
                    crate::vm::errors::E::DEPRECATED,
                    "Case statements followed by a semicolon (;) are deprecated, use a colon (:) instead",
                    c.line,
                );
            }
            if let Some(cond) = &c.cond {
                self.line = cond.line;
                let v = self.compile_expr(cond)?;
                let test = if let Some(result) = case_result {
                    self.emit(Opcode::Case, subj, v, result);
                    result
                } else {
                    v
                };
                case_jumps.push(Some(self.emit_jmp(branch, test)));
            } else {
                case_jumps.push(None);
            }
        }
        let default_jmp = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        let mut has_default = false;
        for (c, j) in cases.iter().zip(case_jumps) {
            match j {
                Some(j) => self.patch_to_here(j),
                None => {
                    has_default = true;
                    self.patch_to_here(default_jmp);
                }
            }
            self.compile_stmts(&c.body)?;
        }
        let end = self.next_op();
        if !has_default {
            self.patch_jmp(default_jmp, end);
        }
        self.end_loop(end, end);
        if let Operand::Tmp(_) = subj {
            self.emit(Opcode::Free, subj, Operand::Unused, Operand::Unused);
        }
        Ok(())
    }

    /// Emit unwind ops for leaving `depth` loops (`handle_loops_and_finally_ex`).
    /// Returns false when there aren't that many loops.
    pub(crate) fn handle_loops_and_finally(
        &mut self,
        mut depth: usize,
        ret: Option<Operand>,
    ) -> bool {
        let vars: Vec<LoopVar> = self.cur().loop_vars.iter().rev().cloned().collect();
        for lv in vars {
            match lv {
                LoopVar::FastCall(tmp, try_idx) => {
                    let i = self.emit(
                        Opcode::FastCall,
                        Operand::Unused,
                        ret.unwrap_or(Operand::Unused),
                        Operand::Tmp(tmp),
                    );
                    self.cur().ops[i].ext = try_idx;
                }
                LoopVar::Discard(tmp) => {
                    self.emit(
                        Opcode::DiscardException,
                        Operand::Tmp(tmp),
                        Operand::Unused,
                        Operand::Unused,
                    );
                }
                _ if depth <= 1 => return true,
                LoopVar::Plain => depth -= 1,
                LoopVar::Foreach(t) => {
                    self.emit_ext(
                        Opcode::FeFree,
                        Operand::Tmp(t),
                        Operand::Unused,
                        Operand::Unused,
                        1,
                    );
                    depth -= 1;
                }
                LoopVar::Switch(t) => {
                    if let Some(t) = t {
                        self.emit_ext(
                            Opcode::Free,
                            Operand::Tmp(t),
                            Operand::Unused,
                            Operand::Unused,
                            1,
                        );
                    }
                    depth -= 1;
                }
            }
        }
        depth == 0 || depth == 1 && ret.is_some()
    }

    fn compile_break_continue(
        &mut self,
        is_break: bool,
        n: Option<&Expr>,
        line: u32,
    ) -> CResult<()> {
        let kw = if is_break { "break" } else { "continue" };
        let depth: i64 = match n {
            None => 1,
            Some(mut e) => {
                while let ExprKind::Parenthesized(inner) = &e.kind {
                    e = inner;
                }
                match e.kind {
                    ExprKind::Int(i) => {
                        if i < 1 {
                            return err(
                                format!("'{kw}' operator accepts only positive integers"),
                                line,
                            );
                        }
                        i
                    }
                    _ => {
                        return err(
                            format!(
                                "'{kw}' operator with non-integer operand is no longer supported"
                            ),
                            line,
                        );
                    }
                }
            }
        };
        let nloops = self.cur().loops.len() as i64;
        if nloops == 0 {
            return err(
                format!("'{kw}' not in the 'loop' or 'switch' context"),
                line,
            );
        }
        if depth > nloops {
            return err(
                format!(
                    "Cannot '{kw}' {depth} level{}",
                    if depth == 1 { "" } else { "s" }
                ),
                line,
            );
        }
        let target_idx = (nloops - depth) as usize;
        let mut is_break = is_break;
        if !is_break && self.cur().loops[target_idx].is_switch {
            // `parent == -1` is the outermost loop (compile.c:5866)
            let outermost = target_idx == 0;
            if depth == 1 {
                if outermost {
                    self.compile_warning(
                        2,
                        "\"continue\" targeting switch is equivalent to \"break\"".to_string(),
                        line,
                    );
                } else {
                    self.compile_warning(
                        2,
                        format!(
                            "\"continue\" targeting switch is equivalent to \"break\". Did you mean to use \"continue {}\"?",
                            depth + 1
                        ),
                        line,
                    );
                }
            } else if outermost {
                self.compile_warning(
                    2,
                    format!(
                        "\"continue {depth}\" targeting switch is equivalent to \"break {depth}\""
                    ),
                    line,
                );
            } else {
                self.compile_warning(
                    2,
                    format!(
                        "\"continue {depth}\" targeting switch is equivalent to \"break {depth}\". Did you mean to use \"continue {}\"?",
                        depth + 1
                    ),
                    line,
                );
            }
            is_break = true;
        }
        // unwind: free loop vars of inner loops (and run finally blocks)
        self.emit_unwind_for_depth(depth as usize, is_break);
        let j = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        // the target is patched by `end_loop`; the finally check runs in pass two
        self.cur().jumps.push(JumpCheck::BrkCont { op: j });
        let l = &mut self.cur().loops[target_idx];
        if is_break {
            l.brk.push(j)
        } else {
            l.cont.push(j)
        }
        Ok(())
    }

    /// Unwind ops for break/continue N: free the vars of the loops being
    /// exited (the innermost target loop's var is freed at its end, or
    /// kept for continue), and run enclosing finally blocks.
    fn emit_unwind_for_depth(&mut self, depth: usize, is_break: bool) {
        let vars: Vec<LoopVar> = self.cur().loop_vars.iter().rev().cloned().collect();
        let mut remaining = depth;
        for lv in vars {
            match lv {
                LoopVar::FastCall(tmp, try_idx) => {
                    let i = self.emit(
                        Opcode::FastCall,
                        Operand::Unused,
                        Operand::Unused,
                        Operand::Tmp(tmp),
                    );
                    self.cur().ops[i].ext = try_idx;
                }
                LoopVar::Discard(tmp) => {
                    self.emit(
                        Opcode::DiscardException,
                        Operand::Tmp(tmp),
                        Operand::Unused,
                        Operand::Unused,
                    );
                }
                other => {
                    if remaining <= 1 {
                        let _ = is_break;
                        return;
                    }
                    match other {
                        LoopVar::Foreach(t) => {
                            self.emit_ext(
                                Opcode::FeFree,
                                Operand::Tmp(t),
                                Operand::Unused,
                                Operand::Unused,
                                1,
                            );
                        }
                        LoopVar::Switch(Some(t)) => {
                            self.emit_ext(
                                Opcode::Free,
                                Operand::Tmp(t),
                                Operand::Unused,
                                Operand::Unused,
                                1,
                            );
                        }
                        _ => {}
                    }
                    remaining -= 1;
                }
            }
        }
    }

    fn compile_return(&mut self, e: Option<&Expr>, line: u32) -> CResult<()> {
        let f = self.cur();
        let is_gen = f.is_generator;
        let by_ref = f.returns_ref && !is_gen;
        // emit_return_type_check: CG(active_class_entry) != NULL
        let what = if f.kind == FnKind::Method {
            "method"
        } else {
            "function"
        };
        if let Some(rt) = f.return_type.clone()
            && !is_gen
        {
            if rt.is_void() && e.is_some() {
                if matches!(e.and_then(Self::literal_value), Some(Zval::Null)) {
                    return err(
                        format!(
                            "A void {what} must not return a value (did you mean \"return;\" instead of \"return null;\"?)"
                        ),
                        line,
                    );
                }
                return err(format!("A void {what} must not return a value"), line);
            }
            if rt.is_never() {
                return err(format!("A never-returning {what} must not return"), line);
            }
            if e.is_none() && !rt.is_void() {
                // mixed allows null, so it takes the "did you mean" form
                if rt.allows_null() {
                    return err(
                        format!(
                            "A {what} with return type must return a value (did you mean \"return null;\" instead of \"return;\"?)"
                        ),
                        line,
                    );
                }
                return err(
                    format!("A {what} with return type must return a value"),
                    line,
                );
            }
        }
        let mut val = match e {
            None => self.lit(Zval::Null),
            Some(e) => {
                // `assert_not_short_circuited` in `compile_return`
                if by_ref && Self::contains_nullsafe(e) {
                    return err("Cannot take reference of a nullsafe chain", line);
                }
                if by_ref && Self::is_variable(e) {
                    self.compile_fetch_ref(e)?
                } else {
                    self.compile_expr(e)?
                }
            }
        };
        // A constant-foldable expression has no runtime value changes between
        // compilation and return.  Read its type from the literal already
        // emitted into this op array; evaluating literal_value here would
        // clone (and, for arrays, allocate) the whole constant again.
        let literal_return_type_ok = match (e, val) {
            (Some(_), Operand::Const(i)) => self
                .cur()
                .literals
                .get(i as usize)
                .map(Zval::ty)
                .zip(self.cur().return_type.as_ref())
                .is_some_and(|(ty, rt)| rt.accepts_scalar(ty)),
            _ => false,
        };
        if self.cur().has_return_type
            && !is_gen
            && let Some(rt) = &self.cur().return_type
            && !rt.is_void()
            && !rt.is_mixed()
            && !literal_return_type_ok
        {
            // VERIFY_RETURN_TYPE produces the (possibly coerced) value
            let t = self.new_tmp();
            self.emit(Opcode::VerifyReturnType, val, Operand::Unused, t);
            val = t;
        }
        // run finally blocks / free loop vars before returning
        let has_finally = self
            .cur()
            .loop_vars
            .iter()
            .any(|v| matches!(v, LoopVar::FastCall(..)));
        if has_finally {
            // keep the value in a TMP while finally runs
            if !matches!(val, Operand::Tmp(_)) {
                let t = self.new_tmp();
                self.emit(Opcode::QmAssign, val, Operand::Unused, t);
                val = t;
            }
        }
        let n = self.cur().loop_vars.len() + 1;
        self.handle_loops_and_finally(n, Some(val));
        // A by-reference return can be changed by a finally block after the
        // first VERIFY_RETURN_TYPE. PHP verifies it again at the return site.
        if by_ref
            && has_finally
            && self
                .cur()
                .return_type
                .as_ref()
                .is_some_and(|rt| !rt.is_void() && !rt.is_mixed())
        {
            let t = self.new_tmp();
            self.emit(Opcode::VerifyReturnType, val, Operand::Unused, t);
            val = t;
        }
        self.line = line;
        let code = if is_gen {
            Opcode::GeneratorReturn
        } else if by_ref {
            Opcode::ReturnByRef
        } else {
            Opcode::Return
        };
        self.emit(code, val, Operand::Unused, Operand::Unused);
        Ok(())
    }

    fn compile_global(&mut self, vars: &[Expr]) -> CResult<()> {
        for v in vars {
            self.line = v.line;
            match &v.kind {
                ExprKind::Var(name) => {
                    if name == b"this" {
                        return err("Cannot use $this as global variable", v.line);
                    }
                    if name == b"_SESSION" {
                        // no CV to bind: create the global itself (FETCH_W + ASSIGN_REF)
                        let n = self.lit_str(name);
                        self.emit_ext(
                            Opcode::PathBegin,
                            n,
                            Operand::Unused,
                            Operand::Unused,
                            path_base::GLOBAL,
                        );
                        let t = self.new_tmp();
                        self.emit(Opcode::MakeRef, Operand::Path, Operand::Unused, t);
                        self.emit(Opcode::Free, t, Operand::Unused, Operand::Unused);
                        continue;
                    }
                    let cv = self.var_read(name, v.line);
                    let n = self.lit_str(name);
                    self.emit(Opcode::BindGlobal, Operand::Cv(cv), n, Operand::Unused);
                }
                ExprKind::VarVar(inner) => {
                    // global $$x: bind by runtime name
                    let n = self.compile_expr(inner)?;
                    self.emit_ext(Opcode::BindGlobal, Operand::Unused, n, Operand::Unused, 1);
                }
                _ => return err("Cannot use non-variable in global statement", v.line),
            }
        }
        Ok(())
    }

    fn compile_static(&mut self, vars: &[php_ast::StaticVar]) -> CResult<()> {
        for sv in vars {
            if sv.name == b"this" {
                return err("Cannot use $this as static variable", self.line);
            }
            let cv = self.lookup_cv(&sv.name);
            let name = ZStr::from_slice(&sv.name);
            if self.cur().statics.iter().any(|s| s.name == name) {
                return err(
                    format!(
                        "Duplicate declaration of static variable ${}",
                        String::from_utf8_lossy(&sv.name)
                    ),
                    self.line,
                );
            }
            let (init, runtime) = match &sv.init {
                None => (None, None),
                Some(e) => match self.try_const_expr(e)? {
                    Some(c) => (Some(c), None),
                    None => (None, Some(e)),
                },
            };
            let idx = self.cur().statics.len() as u32;
            self.cur().statics.push(crate::opcode::StaticVarDecl {
                name,
                init,
                bound: false,
            });
            match runtime {
                None => {
                    self.emit_ext(
                        Opcode::BindStatic,
                        Operand::Cv(cv),
                        Operand::Unused,
                        Operand::Unused,
                        idx | STATIC_BIND_REF,
                    );
                }
                Some(e) => {
                    // 8.3 runtime initializer: BIND_INIT_STATIC_OR_JMP binds and
                    // skips the initializer once the static is initialized
                    let at = self.emit_ext(
                        Opcode::BindStatic,
                        Operand::Cv(cv),
                        Operand::Unused,
                        Operand::Unused,
                        idx | STATIC_INIT_OR_JMP | STATIC_BIND_REF,
                    );
                    let v = self.compile_expr(e)?;
                    self.emit_ext(
                        Opcode::BindStatic,
                        Operand::Cv(cv),
                        v,
                        Operand::Unused,
                        idx | STATIC_ASSIGN_INIT | STATIC_BIND_REF,
                    );
                    self.patch_to_here(at);
                }
            }
        }
        Ok(())
    }

    fn compile_try(
        &mut self,
        body: &[Stmt],
        catches: &[php_ast::CatchClause],
        finally: Option<&[Stmt]>,
        line: u32,
    ) -> CResult<()> {
        if catches.is_empty() && finally.is_none() {
            return err("Cannot use try without catch or finally", line);
        }
        // `label: try { }` must not put the label inside the try: PHP emits a
        // NOP so the label and the try's first op differ (compile_try)
        if self
            .cur()
            .last_label
            .is_some_and(|l| l.op == self.next_op())
        {
            self.emit(
                Opcode::Nop,
                Operand::Unused,
                Operand::Unused,
                Operand::Unused,
            );
        }
        let try_idx = self.cur().try_catch.len() as u32;
        let start = self.next_op() as u32;
        self.cur().try_catch.push(TryCatch {
            try_op: start,
            ..Default::default()
        });
        let orig_try = self.cur().cur_try;
        let fast_call = if finally.is_some() {
            let t = match self.new_tmp() {
                Operand::Tmp(t) => t,
                _ => unreachable!(),
            };
            self.cur().loop_vars.push(LoopVar::FastCall(t, try_idx));
            Some(t)
        } else {
            None
        };
        self.cur().cur_try = Some(try_idx);
        self.compile_stmts(body)?;
        let mut jumps = Vec::new();
        if !catches.is_empty() {
            jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
        }
        for (i, c) in catches.iter().enumerate() {
            let is_last_catch = i + 1 == catches.len();
            let mut multi_jumps = Vec::new();
            let mut last_catch_op = 0;
            for (j, t) in c.types.iter().enumerate() {
                let is_last_class = j + 1 == c.types.len();
                let lc = t.text.to_ascii_lowercase();
                if t.kind == NameKind::Unqualified
                    && Self::is_special_class(&lc)
                    && !t.text.contains(&b'\\')
                {
                    return err("Bad class name in the catch statement", c.line);
                }
                let cname = self.resolve_class_name(t, c.line)?;
                let at = self.next_op();
                if i == 0 && j == 0 {
                    self.cur().try_catch[try_idx as usize].catch_op = at as u32;
                }
                let cn = self.lit(Zval::Str(cname));
                let res = match &c.var {
                    Some(v) => {
                        if v == b"this" {
                            return err("Cannot re-assign $this", c.line);
                        }
                        Operand::Cv(self.lookup_cv(v))
                    }
                    None => Operand::Unused,
                };
                let op = self.emit(Opcode::Catch, cn, Operand::Unused, res);
                // `CG(lineno) = catch_ast->lineno`: the catch clause's own
                // line, reported when the assignment to the CV fails
                self.cur().ops[op].line = c.line;
                if is_last_catch && is_last_class {
                    self.cur().ops[op].ext = 1; // LAST_CATCH
                }
                last_catch_op = op;
                if !is_last_class {
                    multi_jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
                    let next = self.next_op();
                    self.patch_jmp(op, next);
                }
            }
            for j in multi_jumps {
                self.patch_to_here(j);
            }
            self.compile_stmts(&c.body)?;
            if !is_last_catch {
                jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
                let next = self.next_op();
                self.patch_jmp(last_catch_op, next);
            }
        }
        for j in jumps {
            self.patch_to_here(j);
        }
        if let (Some(fin), Some(fc)) = (finally, fast_call) {
            self.cur().loop_vars.pop();
            self.cur().loop_vars.push(LoopVar::Discard(fc));
            let fcall = self.emit(
                Opcode::FastCall,
                Operand::Unused,
                Operand::Unused,
                Operand::Tmp(fc),
            );
            self.cur().ops[fcall].ext = try_idx;
            let jmp = self.emit_jmp(Opcode::Jmp, Operand::Unused);
            let fin_start = self.next_op();
            self.cur().try_catch[try_idx as usize].finally_op = fin_start as u32;
            // FAST_CALLs emitted by return/break/continue inside the try
            // (resolve_finally_calls)
            for i in start as usize..fin_start {
                let op = &mut self.cur().ops[i];
                if op.code == Opcode::FastCall && op.ext == try_idx && op.jmp == 0 {
                    op.jmp = fin_start as u32;
                }
            }
            self.patch_jmp(fcall, fin_start);
            self.cur().in_finally += 1;
            self.cur().cur_try = orig_try;
            self.compile_stmts(fin)?;
            self.cur().in_finally -= 1;
            let fin_end = self.next_op();
            self.cur().try_catch[try_idx as usize].finally_end = fin_end as u32;
            let r = self.emit(
                Opcode::FastRet,
                Operand::Tmp(fc),
                Operand::Unused,
                Operand::Unused,
            );
            // op2.num of FAST_RET: this try; the dispatch helper walks
            // outward from it by op ranges
            self.cur().ops[r].ext = try_idx + 1;
            self.patch_to_here(jmp);
            self.cur().loop_vars.pop();
        }
        self.cur().cur_try = orig_try;
        Ok(())
    }

    fn compile_unset(&mut self, v: &Expr) -> CResult<()> {
        match &v.kind {
            ExprKind::Var(n) => {
                if n == b"this" {
                    return err("Cannot unset $this", v.line);
                }
                if n == b"GLOBALS" {
                    return err(
                        "$GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax",
                        v.line,
                    );
                }
                if n == b"_SESSION" {
                    // auto-global: UNSET_VAR on the global symbol table
                    let lit = self.lit_str(n);
                    self.emit_ext(Opcode::UnsetVar, lit, Operand::Unused, Operand::Unused, 1);
                    return Ok(());
                }
                let cv = self.lookup_cv(n);
                self.emit(
                    Opcode::UnsetCv,
                    Operand::Cv(cv),
                    Operand::Unused,
                    Operand::Unused,
                );
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                self.emit(Opcode::UnsetVar, n, Operand::Unused, Operand::Unused);
            }
            ExprKind::Dim(base, idx) => {
                let Some(idx) = idx else {
                    return err("Cannot use [] for unsetting", v.line);
                };
                if Self::is_globals_var(base) {
                    let n = self.compile_expr(idx)?;
                    self.emit(Opcode::UnsetVar, n, Operand::Unused, Operand::Unused);
                    self.cur().ops.last_mut().unwrap().ext = 1; // global scope
                    return Ok(());
                }
                self.check_nullsafe_write(base)?;
                let mut d = Vec::new();
                let container = self.delayed_dim_container(base, &mut d)?;
                let k = self.compile_expr(idx)?;
                self.emit_delayed(d);
                self.emit(Opcode::UnsetDim, container, k, Operand::Unused);
            }
            ExprKind::Prop(base, name) => {
                self.check_nullsafe_write(base)?;
                let mut d = Vec::new();
                let container = self.delayed_obj_container(base, &mut d)?;
                let n = self.compile_member_name(name)?;
                self.emit_delayed(d);
                self.emit(Opcode::UnsetObj, container, n, Operand::Unused);
            }
            ExprKind::NullsafeProp(..) => {
                return err("Can't use nullsafe operator in write context", v.line);
            }
            ExprKind::StaticProp(class, name) => {
                let (c, ext) = self.compile_class_ref(class)?;
                let n = self.compile_static_prop_name(name)?;
                self.emit_ext(Opcode::UnsetStaticProp, c, n, Operand::Unused, ext);
            }
            _ => {
                if Self::is_call(v) || matches!(v.kind, ExprKind::Pipe(..)) {
                    return err(super::expr::write_ctx_call_msg(v), v.line);
                }
                return err("Cannot unset expression", v.line);
            }
        }
        Ok(())
    }

    pub(crate) fn check_nullsafe_write(&self, e: &Expr) -> CResult<()> {
        if Self::contains_nullsafe(e) {
            return err("Can't use nullsafe operator in write context", e.line);
        }
        Ok(())
    }

    pub(crate) fn contains_nullsafe(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::NullsafeProp(..) | ExprKind::NullsafeMethodCall(..) => true,
            ExprKind::Dim(b, _) | ExprKind::Prop(b, _) => Self::contains_nullsafe(b),
            ExprKind::MethodCall(b, _, _) => Self::contains_nullsafe(b),
            // `null?->foo()::$bar` is a nullsafe chain; a write of it is
            // "Can't use nullsafe operator in write context"
            ExprKind::StaticProp(c, _)
            | ExprKind::ClassConst(c, _)
            | ExprKind::StaticCall(c, _, _) => Self::contains_nullsafe(c),
            _ => false,
        }
    }

    pub(crate) fn is_globals_var(e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n) if n == b"GLOBALS")
    }

    pub(crate) fn _unused_fnkind(&self) -> FnKind {
        self.cur_kind()
    }

    pub(crate) fn cur_kind(&self) -> FnKind {
        self.fns.last().unwrap().kind
    }
}

#[allow(dead_code)]
fn _name_text(n: &Name) -> &[u8] {
    &n.text
}
