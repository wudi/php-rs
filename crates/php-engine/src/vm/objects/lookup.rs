//! Property and method resolution, visibility and mangled names.

use std::rc::Rc;

use super::cache::property_write_mask;
use super::{MethodLookup, PropLookup};
use crate::class::{ClassEntry, PropInfo, PropInfoRef, cflags};
use crate::func::{Func, FuncRef, acc};
use crate::object::{SLOT_REINIT, SLOT_RO_INIT, ZObj};
use crate::opcode::{Op, Opcode, PropertyWrite};
use crate::vm::{E, Vm, errors, lowercase_lookup_name};
use crate::zval::{ZStr, Zval};

pub fn visibility_str(flags: u32) -> &'static str {
    if flags & acc::PRIVATE != 0 {
        "private"
    } else if flags & acc::PROTECTED != 0 {
        "protected"
    } else {
        "public"
    }
}

/// `prop_info->prototype`: the topmost ancestor that declares the same
/// (non-private) property, which is the class the visibility is checked
/// against. A private declaration is its own prototype.
pub(crate) fn prop_prototype_of(info: &PropInfo) -> Rc<ClassEntry> {
    if info.flags & acc::PRIVATE != 0 {
        return crate::class::class_by_id(info.ce);
    }
    let mut best = crate::class::class_by_id(info.ce);
    let mut c = best.parent.clone();
    while let Some(p) = c {
        if let Some(i) = p.props.get(&info.name)
            && i.flags & acc::PRIVATE == 0
        {
            best = crate::class::class_by_id(i.ce);
        }
        c = p.parent.clone();
    }
    best
}

/// `check_protected`.
pub fn check_protected(ce: &ClassEntry, scope: Option<&Rc<ClassEntry>>) -> bool {
    let Some(scope) = scope else { return false };
    let mut c = Some(ce);
    while let Some(x) = c {
        if x.id == scope.id {
            return true;
        }
        c = x.parent.as_deref();
    }
    let mut c = Some(scope.as_ref());
    while let Some(x) = c {
        if x.id == ce.id {
            return true;
        }
        c = x.parent.as_deref();
    }
    false
}

/// Root class declaring a method (`get_function_root_class`).
fn root_class(f: &Func) -> Option<Rc<ClassEntry>> {
    f.scope.map(crate::class::class_by_id)
}

/// Mangled property name: "\0Class\0name" (private), "\0*\0name" (protected).
#[inline]
pub fn mangle_prop_name(info: &PropInfo) -> ZStr {
    if info.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
        return info.name.clone();
    }
    info.mangled_name
        .get_or_init(|| build_mangled_name(info))
        .clone()
}

// Only the first lookup needs the declaring class and a name buffer.
#[cold]
fn build_mangled_name(info: &PropInfo) -> ZStr {
    let class;
    let scope = if info.flags & acc::PRIVATE != 0 {
        class = crate::class::class_by_id(info.ce);
        class.name.as_bytes()
    } else {
        b"*"
    };
    let mut s = ZStr::with_capacity(2 + scope.len() + info.name.len());
    s.extend_from_slice(b"\0");
    s.extend_from_slice(scope);
    s.extend_from_slice(b"\0");
    s.extend_from_slice(info.name.as_bytes());
    let _ = s.array_hash();
    s
}

/// Split a mangled name into (class or "*", name).
pub fn unmangle(name: &[u8]) -> (Option<&[u8]>, &[u8]) {
    if name.first() == Some(&0)
        && let Some(p) = name[1..].iter().position(|&c| c == 0)
    {
        let class = &name[1..1 + p];
        let rem = &name[2 + p..];
        if let Some(q) = rem.iter().position(|&c| c == 0) {
            return (Some(class), &rem[q + 1..]);
        }
        return (Some(class), rem);
    }
    (None, name)
}

impl Vm<'_> {
    pub(crate) fn frame_strict(&self, fi: usize) -> bool {
        match self.frames.get(fi).and_then(|f| f.oa()) {
            Some(oa) => oa.strict_types,
            None => {
                // internal frame: strictness of the calling user code
                self.user_frame_idx()
                    .and_then(|i| self.frames[i].oa())
                    .map(|o| o.strict_types)
                    .unwrap_or(false)
            }
        }
    }

    pub(crate) fn scope_of(&self, fi: usize) -> Option<Rc<ClassEntry>> {
        self.frames.get(fi).and_then(|f| f.scope_entry())
    }

    /// `get_property_offset`.
    pub(crate) fn prop_lookup(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
    ) -> PropLookup {
        self.prop_lookup_inner(ce, name, scope, false)
    }

    /// `get_property_offset`. `silent` is set for `BP_VAR_IS`, `isset`,
    /// and a class that has the corresponding magic method.
    pub(crate) fn prop_lookup_inner(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> PropLookup {
        let Some(info) = ce.props.get(name).cloned() else {
            // get_property_offset: an undeclared "\0..." name is never a
            // dynamic property (it would collide with the mangled names)
            if name.first() == Some(&0) {
                return PropLookup::Wrong(None);
            }
            return PropLookup::Dynamic;
        };
        let mut info = info;
        let mut flags = info.flags;
        if flags & (acc::CHANGED | acc::PRIVATE | acc::PROTECTED) != 0
            && scope.map(|s| s.id) != Some(info.ce)
        {
            let mut resolved = false;
            if flags & acc::CHANGED != 0 {
                // a private property of the (ancestor) scope class
                if let Some(s) = scope
                    && ce.instance_of(s)
                    && let Some(p) = s.props.get(name)
                    && p.ce == s.id
                    && p.flags & acc::PRIVATE != 0
                    && (p.flags & acc::STATIC == 0 || flags & acc::STATIC != 0)
                {
                    info = p.clone();
                    flags = info.flags;
                    resolved = true;
                }
                if !resolved && flags & acc::PUBLIC != 0 {
                    resolved = true;
                }
            }
            if !resolved {
                if flags & acc::PRIVATE != 0 {
                    if info.ce != ce.id {
                        return PropLookup::Dynamic;
                    }
                    return PropLookup::Wrong(Some(info));
                } else if flags & acc::PROTECTED != 0 {
                    let proto = crate::class::class_by_id(info.ce);
                    let proto = self.prop_prototype_class(&proto, name);
                    if !check_protected(&proto, scope) {
                        return PropLookup::Wrong(Some(info));
                    }
                }
            }
        }
        if flags & acc::STATIC != 0 {
            // the instance fetch continues as a dynamic property, after the notice
            if !silent {
                self.notice_static_as_instance(ce, name);
            }
            return PropLookup::Dynamic;
        }
        if info.has_hooks() {
            return PropLookup::Hooked(info);
        }
        PropLookup::Slot(info.slot as usize, info)
    }

    /// The topmost ancestor that declares a protected property (its prototype).
    fn prop_prototype_class(&self, ce: &Rc<ClassEntry>, name: &[u8]) -> Rc<ClassEntry> {
        let mut best = ce.clone();
        let mut c = ce.parent.clone();
        while let Some(p) = c {
            if let Some(i) = p.props.get(name)
                && i.flags & acc::PRIVATE == 0
            {
                best = crate::class::class_by_id(i.ce);
            }
            c = p.parent.clone();
        }
        best
    }

    /// `check_property_access`: may `scope` see the table entry `name`?
    /// Used by `zho_build_properties_ex(check_access)` and FE_FETCH.
    pub(crate) fn prop_name_accessible(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if name.as_bytes().first() != Some(&0) {
            // unmangled: `get_property_info` then the public check
            return match self.prop_lookup_inner(ce, name.as_bytes(), scope, true) {
                PropLookup::Dynamic => true,
                PropLookup::Wrong(_) => false,
                PropLookup::Slot(_, info) | PropLookup::Hooked(info) => {
                    info.flags & acc::PUBLIC != 0
                }
            };
        }
        // a mangled name: the plain name resolves through the current scope,
        // and its mangled form must match the one asked for
        let (class, plain) = unmangle(name.as_bytes());
        let Some(class) = class else { return false };
        let info = match self.prop_lookup_inner(ce, plain, scope, true) {
            PropLookup::Dynamic | PropLookup::Wrong(_) => return false,
            PropLookup::Slot(_, info) | PropLookup::Hooked(info) => info,
        };
        if class == b"*" {
            // a protected entry: the plain name must still resolve here
            return info.flags & acc::PRIVATE == 0
                && mangle_prop_name(&info).as_bytes() == name.as_bytes();
        }
        // a private entry: the mangled class must be the one that resolves
        info.flags & acc::PRIVATE != 0 && mangle_prop_name(&info).as_bytes() == name.as_bytes()
    }

    /// `check_property_access`: a private slot is reachable only from the
    /// class that declares it (the reflection `fake_scope` case).
    pub(super) fn private_slot_in_scope(
        _o: &ZObj,
        info: &PropInfoRef,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if info.flags & crate::func::acc::PRIVATE == 0 {
            return true;
        }
        scope.map(|s| s.id) == Some(info.ce)
    }

    fn notice_static_as_instance(&mut self, ce: &ClassEntry, name: &[u8]) {
        let mut m = b"Accessing static property ".to_vec();
        m.extend_from_slice(crate::zval::prefix_nul(ce.name.as_bytes()));
        m.extend_from_slice(b"::$");
        m.extend_from_slice(name);
        m.extend_from_slice(b" as non static");
        let (f, l) = self.current_location();
        self.error_at_bytes(E::NOTICE, &m, f, l);
    }

    pub(super) fn bad_property_access(
        &mut self,
        info: &Option<PropInfoRef>,
        ce: &ClassEntry,
        name: &[u8],
    ) {
        let Some(info) = info else {
            self.plain_error("Cannot access property starting with \"\\0\"");
            return;
        };
        self.plain_error(format!(
            "Cannot access {} property {}::${}",
            visibility_str(info.flags),
            ce.name.c_str(),
            String::from_utf8_lossy(name)
        ));
    }

    /// `asymmetric_property_has_set_access`: the declaring class or, for
    /// protected(set), any scope related to the *prototype's* class (the
    /// topmost ancestor declaring the property).
    pub(crate) fn has_set_access(info: &PropInfo, scope: Option<&Rc<ClassEntry>>) -> bool {
        let set_vis = info.flags & acc::PPP_SET_MASK;
        if set_vis == 0 || set_vis == acc::PUBLIC_SET {
            return true;
        }
        let Some(s) = scope else { return false };
        if s.id == info.ce {
            return true;
        }
        if set_vis == acc::PRIVATE_SET {
            return false;
        }
        let proto = crate::vm::objects::prop_prototype_of(info);
        check_protected(&proto, Some(s))
    }

    /// Fetch of a static property for a write that is not a plain assignment
    /// (`++`, `+=`, `&$prop`, `$prop[]`, `$prop =&`). An object value is
    /// separated and the write lands on the object (`fetch_static_prop_helper`).
    /// Unset of an uninitialized value is silent. Anything else is
    /// "indirectly modify".
    pub(crate) fn static_indirect_forbidden(
        &mut self,
        info: &PropInfo,
        scope: Option<&Rc<ClassEntry>>,
        v: &Zval,
        unset: bool,
    ) -> bool {
        if info.flags & acc::PPP_SET_MASK == 0 || Self::has_set_access(info, scope) {
            return false;
        }
        if matches!(v, Zval::Obj(_)) || (unset && v.is_undef()) {
            return false;
        }
        self.asymmetric_visibility_error(info, "indirectly modify", scope);
        true
    }

    pub(crate) fn asymmetric_visibility_error(
        &mut self,
        info: &PropInfo,
        operation: &str,
        scope: Option<&Rc<ClassEntry>>,
    ) {
        let decl = crate::class::class_by_id(info.ce);
        let vis = if info.flags & acc::PRIVATE_SET != 0 {
            "private(set)"
        } else if info.flags & acc::READONLY != 0 {
            "protected(set) readonly"
        } else {
            "protected(set)"
        };
        let from = match scope {
            Some(s) => format!("scope {}", s.name.c_str()),
            None => "global scope".to_string(),
        };
        self.plain_error(format!(
            "Cannot {operation} {vis} property {}::${} from {from}",
            decl.name.c_str(),
            info.name.to_string_lossy()
        ));
    }

    /// Readonly / asymmetric visibility checks for a write. Ok(false) = error raised.
    pub(super) fn check_write_visibility(
        &mut self,
        info: &PropInfo,
        _ce: &Rc<ClassEntry>,
        _name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        o: &ZObj,
        slot: usize,
    ) -> Option<bool> {
        if info.is_readonly() {
            let sf = o.slot_flag(slot);
            let reinit = sf & SLOT_REINIT != 0;
            let initialized =
                (!o.props.borrow()[slot].is_undef() || sf & SLOT_RO_INIT != 0) && !reinit;
            if initialized {
                let decl = crate::class::class_by_id(info.ce);
                self.plain_error(format!(
                    "Cannot modify readonly property {}::${}",
                    decl.name.c_str(),
                    info.name.to_string_lossy()
                ));
                return Some(false);
            }
        }
        if !Self::has_set_access(info, scope) {
            self.asymmetric_visibility_error(info, "modify", scope);
            return Some(false);
        }
        Some(true)
    }

    // ---- static properties ----------------------------------------------------------------------

    /// Resolve a static property cell (`fetch_static_property_address`).
    pub(crate) fn static_prop_cell(
        &mut self,
        fi: usize,
        op: &Op,
        kind: u32,
        silent: bool,
    ) -> Option<(Rc<std::cell::RefCell<Zval>>, PropInfoRef)> {
        let ce = self.resolve_class_operand(fi, op.op1, kind)?;
        let n = self.rd(fi, op.op2);
        let name = self.to_zstr(&n)?;
        let scope = self.scope_of(fi);
        let (cell, info) = self.find_static_prop(&ce, &name, scope.as_ref(), silent)?;
        // Trait access emits a diagnostic every time. Keep the cache free
        // of request-owned cells and resolve the live slot on every hit.
        if op.jmp != 0
            && matches!(
                op.code,
                Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs | Opcode::AssignStaticProp
            )
            && ce.flags & cflags::TRAIT == 0
            && !self.unresolved_variance.contains(&ce.id)
            && !info.has_hooks()
            && (op.code != Opcode::AssignStaticProp
                || (!info.is_readonly() && Self::has_set_access(&info, scope.as_ref())))
        {
            self.frames[fi].oa().unwrap().property_cache.insert_write(
                op.jmp,
                ce.id,
                scope.as_ref().map(|s| s.id),
                info.slot,
                PropertyWrite {
                    mask: property_write_mask(&info),
                    classes: None,
                },
            );
        }
        Some((cell, info))
    }

    pub fn find_static_prop(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> Option<(Rc<std::cell::RefCell<Zval>>, PropInfoRef)> {
        if !self.init_statics(ce) {
            return None;
        }
        // `std_get_static_property`: visibility is checked before the
        // static flag, so a private instance property says "cannot access"
        // rather than "undeclared static".
        let info = match ce.props.get(name) {
            Some(i) => i.clone(),
            None => {
                if !silent {
                    self.plain_error(format!(
                        "Access to undeclared static property {}::${}",
                        ce.name.c_str(),
                        String::from_utf8_lossy(name)
                    ));
                }
                return None;
            }
        };
        if info.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope.map(|s| s.id) != Some(info.ce)
        {
            let decl = crate::class::class_by_id(info.ce);
            let ok = if info.flags & acc::PRIVATE != 0 {
                false
            } else {
                check_protected(&decl, scope)
            };
            if !ok {
                if !silent {
                    self.plain_error(format!(
                        "Cannot access {} property {}::${}",
                        visibility_str(info.flags),
                        ce.name.c_str(),
                        String::from_utf8_lossy(name)
                    ));
                }
                return None;
            }
        }
        if !info.is_static() {
            if !silent {
                self.plain_error(format!(
                    "Access to undeclared static property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(name)
                ));
            }
            return None;
        }
        if ce.flags & cflags::TRAIT != 0 && !self.const_eval_silent {
            // std_read_static_property: a trait has no class storage of
            // its own to read
            self.deprecated(format!(
                "Accessing static trait property {}::${} is deprecated, it should only be accessed on a class using the trait",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
        }
        let cell = ce.statics[info.slot as usize].clone();
        Some((cell, info))
    }

    /// `typed_property_uninitialized_access` for a static property: a
    /// read (`BP_VAR_R`/`BP_VAR_RW`) of an unset typed static is an Error.
    pub(crate) fn uninit_static_prop(&mut self, info: &PropInfo) {
        let decl = crate::class::class_by_id(info.ce);
        self.plain_error(format!(
            "Typed static property {}::${} must not be accessed before initialization",
            decl.name.c_str(),
            info.name.to_string_lossy()
        ));
    }

    // ---- methods ------------------------------------------------------------------------------------

    /// Apply instance visibility and private ancestor selection to an
    /// entry already found under its lowercase method name.
    pub(crate) fn resolve_known_method(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        method: &FuncRef,
        scope: Option<&Rc<ClassEntry>>,
    ) -> MethodLookup {
        self.find_method_with_scope(obj_ce, lc, Some(method), false, |_| scope.cloned())
    }

    pub(in crate::vm) fn find_method_lowercase(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        late_static: bool,
    ) -> MethodLookup {
        self.find_method_with_scope(obj_ce, lc, obj_ce.methods.get(lc), late_static, |_| {
            scope.cloned()
        })
    }

    pub(in crate::vm) fn find_instance_method_in_frame(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        name: &[u8],
        fi: usize,
        cache_info: u32,
    ) -> MethodLookup {
        use crate::opcode::METHOD_NAME_LOWERCASE;

        let mut buffer = [0; 64];
        let lc = if cache_info & METHOD_NAME_LOWERCASE != 0 {
            std::borrow::Cow::Borrowed(name)
        } else {
            lowercase_lookup_name(name, &mut buffer)
        };
        let cache_slot = cache_info & !METHOD_NAME_LOWERCASE;
        let method = obj_ce.methods.get_full(lc.as_ref());
        if cache_slot != 0
            && !obj_ce.has_internal_handlers
            && let Some((index, _, f)) = method
            // CHANGED can select a caller's private ancestor method.
            && f.flags & (acc::PPP_MASK | acc::CHANGED | acc::STATIC | acc::ABSTRACT) == acc::PUBLIC
            && let Some(oa) = self.frames[fi].oa()
        {
            oa.method_cache
                .insert_scoped(cache_slot, obj_ce.id, None, index);
            return MethodLookup::Found(f.clone());
        }
        let found =
            self.find_method_with_scope(obj_ce, &lc, method.map(|(_, _, f)| f), false, |vm| {
                vm.scope_of(fi)
            });
        if cache_slot != 0
            && !obj_ce.has_internal_handlers
            && let MethodLookup::Found(ref resolved_f) = found
            && resolved_f.flags & (acc::STATIC | acc::ABSTRACT) == 0
            && let Some((index, _, table_f)) = method
            && std::ptr::eq(&**resolved_f, &**table_f)
            && let Some(caller_scope) = self.frames[fi].scope()
            && let Some(oa) = self.frames[fi].oa()
        {
            oa.method_cache
                .insert_scoped(cache_slot, obj_ce.id, Some(caller_scope), index);
        }
        found
    }

    fn find_method_with_scope(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        method: Option<&FuncRef>,
        late_static: bool,
        scope: impl FnOnce(&Self) -> Option<Rc<ClassEntry>>,
    ) -> MethodLookup {
        let Some(f) = method.cloned() else {
            if let Some(c) = obj_ce.magic.call.clone() {
                return MethodLookup::Magic(c);
            }
            return MethodLookup::NotFound;
        };
        if f.flags & (acc::PRIVATE | acc::PROTECTED | acc::CHANGED) != 0 {
            let scope = scope(self);
            let scope = scope.as_ref();
            if f.scope != scope.map(|s| s.id) {
                if f.flags & acc::CHANGED != 0 && !late_static {
                    // the calling scope's own private method wins over the
                    // inherited prototype (`get_parent_private_method`)
                    if let Some(s) = scope
                        && obj_ce.instance_of(s)
                        && let Some(pf) = s.methods.get(lc)
                        && pf.flags & acc::PRIVATE != 0
                        && pf.scope == Some(s.id)
                    {
                        return self.check_abstract(pf.clone());
                    }
                    if f.flags & acc::PUBLIC != 0 {
                        return self.check_abstract(f);
                    }
                }
                if f.flags & acc::PRIVATE != 0 {
                    if let Some(c) = obj_ce.magic.call.clone() {
                        return MethodLookup::Magic(c);
                    }
                    return MethodLookup::Inaccessible(f);
                }
                if f.flags & acc::PROTECTED != 0 {
                    let root = root_class(&f);
                    let ok = match &root {
                        Some(r) => check_protected(&self.method_prototype_class(r, lc), scope),
                        None => true,
                    };
                    if !ok {
                        if let Some(c) = obj_ce.magic.call.clone() {
                            return MethodLookup::Magic(c);
                        }
                        return MethodLookup::Inaccessible(f);
                    }
                }
            }
        }
        self.check_abstract(f)
    }

    fn check_abstract(&mut self, f: FuncRef) -> MethodLookup {
        if f.is_abstract() {
            return MethodLookup::Abstract(f);
        }
        MethodLookup::Found(f)
    }

    /// For protected methods, the topmost ancestor declaring the method.
    fn method_prototype_class(&self, ce: &Rc<ClassEntry>, lc: &[u8]) -> Rc<ClassEntry> {
        let mut best = ce.clone();
        let mut c = ce.parent.clone();
        while let Some(p) = c {
            if let Some(m) = p.methods.get(lc)
                && m.flags & acc::PRIVATE == 0
                && let Some(s) = m.scope
            {
                best = crate::class::class_by_id(s);
            }
            c = p.parent.clone();
        }
        best
    }

    pub(crate) fn method_access_error(&mut self, f: &Func, scope: Option<&Rc<ClassEntry>>) {
        let from = match scope {
            Some(s) => format!("scope {}", s.name.c_str()),
            None => "global scope".to_string(),
        };
        let vis = visibility_str(f.flags);
        self.plain_error(format!(
            "Call to {vis} method {}() from {from}",
            errors::func_display_name(f)
        ));
    }
}
