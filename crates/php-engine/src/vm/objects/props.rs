//! Instance property reads, writes, existence checks and unsets.

use std::rc::Rc;

use super::cache::{accepts_declared_value, cacheable_property_object};
use super::hooks::{GUARD_GET, GUARD_ISSET, GUARD_SET, GUARD_UNSET};
use super::{PROPERTY_CACHE_BLOCKED_FLAGS, PropLookup, defined_property};
use crate::array::{BoxArray, Key, ZArray};
use crate::class::{ClassEntry, PropInfoRef};
use crate::object::{SLOT_REINIT, SLOT_RO_INIT, SLOT_UNSET, ZObj};
use crate::opcode::{Op, Operand};
use crate::vm::paths::Keep;
use crate::vm::{E, Vm, execute, ops, typecheck};
use crate::zval::{ZStr, Zval};

pub(crate) fn plain_stdclass(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"stdclass"
        && o.flags() & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) == 0
}

fn allows_dynamic(ce: &ClassEntry) -> bool {
    let mut c = Some(ce);
    while let Some(x) = c {
        if x.flags & crate::class::cflags::ALLOW_DYNAMIC_PROPERTIES != 0
            || x.lcname.as_bytes() == b"stdclass"
        {
            return true;
        }
        c = x.parent.as_deref();
    }
    false
}

impl Vm<'_> {
    pub(super) fn undefined_property(&mut self, o: &ZObj, name: &[u8]) {
        // the static-as-instance notice already ran in `prop_lookup`
        let mut m = b"Undefined property: ".to_vec();
        m.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
        m.extend_from_slice(b"::$");
        m.extend_from_slice(name);
        let (f, l) = self.current_location();
        self.error_at_bytes(E::WARNING, &m, f, l);
    }

    /// FETCH_OBJ_R / FETCH_OBJ_IS on any value.
    pub(crate) fn fetch_obj_read(&mut self, fi: usize, v: &Zval, name: &ZStr, is: bool) -> Zval {
        match v {
            Zval::Obj(o) => {
                let scope = self.scope_of(fi);
                // a `&get` hook returns a reference, and FETCH_OBJ_R
                // leaves it in place (the reference is the fetched zval)
                self.read_property(o, name, scope.as_ref(), is)
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.fetch_obj_read(fi, &v, name, is)
            }
            other => {
                if !is {
                    let t = match other {
                        Zval::Undef | Zval::Null => "null".to_string(),
                        v => v.value_name(),
                    };
                    self.warn(format!(
                        "Attempt to read property \"{}\" on {t}",
                        name.to_string_lossy()
                    ));
                }
                Zval::Null
            }
        }
    }

    /// `std_read_property`.
    pub fn read_property(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
    ) -> Zval {
        self.read_property_with_site(o, name, scope, is, None)
    }

    pub(super) fn read_property_with_site(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
        site: Option<(usize, u32)>,
    ) -> Zval {
        if plain_stdclass(o) && name.first() != Some(&0) {
            if let Some(value) = o
                .dyn_props
                .borrow()
                .as_ref()
                .and_then(|props| props.query_str(name, Zval::deref))
            {
                return value;
            }
            return self.read_property_magic(o, name, is, false, None);
        }
        if let Some(r) = crate::builtins::classes::read_property_hook(self, o, name, is) {
            return r;
        }
        let ce = o.ce().clone();
        // An initialized lazy proxy forwards a read to its real instance when
        // the instance's own magic guard is already set (GH-21478).
        if (ce.magic.get.is_some() || (is && ce.magic.isset.is_some()))
            && let Some(inst) = self.lazy_proxy_instance(o)
        {
            let kind = if is && ce.magic.isset.is_some() {
                GUARD_ISSET
            } else {
                GUARD_GET
            };
            if Self::guard_active(&inst, name, kind) {
                return self.read_property(&inst, name, scope, is);
            }
        }
        let silent = is || ce.magic.get.is_some();
        match self.prop_lookup_inner(&ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                if let Some(value) = defined_property(o, i) {
                    if let Some((fi, site)) = site
                        && cacheable_property_object(o)
                    {
                        let scope = scope.map(|scope| scope.id);
                        self.frames[fi]
                            .oa()
                            .unwrap()
                            .property_cache
                            .insert(site, ce.id, scope, info.slot);
                    }
                    return value;
                }
                let was_unset = o.slot_flag(i) & SLOT_UNSET != 0;
                // a lazily-initialized slot initializes the object before
                // __get() can see it (std_read_property's uninit_error)
                if Self::must_init_slot(o, Some(&info)) {
                    return self.read_uninit_prop(o, name, scope, is, Some(&info));
                }
                // "Skip __get() for uninitialized typed properties"
                if info.ty.is_some() && !was_unset {
                    return self.read_uninit_prop(o, name, scope, is, Some(&info));
                }
                self.read_property_magic(o, name, is, info.ty.is_some(), Some(&info))
            }
            PropLookup::Dynamic => {
                if let Some(d) = o.dyn_props.borrow().as_ref()
                    && let Some(v) = d.query_str(name, Zval::deref)
                {
                    return v;
                }
                self.read_property_magic(o, name, is, false, None)
            }
            PropLookup::Hooked(info) => {
                // A backed setter without a getter has an ordinary read
                // offset. Undefined slots still need the hooked diagnostics.
                if let Some((fi, site)) = site
                    && info.hooks[0].is_none()
                    && !info.is_virtual()
                    && cacheable_property_object(o)
                    && let Some(value) = defined_property(o, info.slot as usize)
                {
                    self.frames[fi].oa().unwrap().property_cache.insert(
                        site,
                        ce.id,
                        scope.map(|s| s.id),
                        info.slot,
                    );
                    return value;
                }
                // read_property returns the reference itself for a `&get` hook
                self.read_hooked_property(o, &info, name, is)
            }
            PropLookup::Wrong(info) => {
                // the magic isset/get sequence runs before the wrong-offset
                // error (std_read_property)
                if is && ce.magic.isset.is_some() && !Self::guard_active(o, name, GUARD_ISSET) {
                    return self.read_property_magic(o, name, is, false, None);
                }
                if let Some(g) = ce.magic.get.clone()
                    && !Self::guard_active(o, name, GUARD_GET)
                {
                    return self
                        .call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())])
                        .unwrap_or(Zval::Null);
                }
                if !is {
                    self.bad_property_access(&info, &ce, name);
                }
                Zval::Null
            }
        }
    }

    /// `uninit_error`: a lazy slot initializes the object (and the read is
    /// retried); otherwise an uninitialized typed property errors and an
    /// untyped one falls through to the undefined-property path.
    fn read_uninit_prop(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
        info: Option<&PropInfoRef>,
    ) -> Zval {
        if Self::must_init_slot(o, info) {
            // `guard_type` from zobj is re-set on the instance so its own
            // __get/__isset is not re-entered by the retry
            let guard = if Self::guard_active(o, name, GUARD_GET) {
                Some(GUARD_GET)
            } else if is && Self::guard_active(o, name, GUARD_ISSET) {
                Some(GUARD_ISSET)
            } else {
                None
            };
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return Zval::Null;
            };
            let Some(g) = guard else {
                return self.read_property(&inst, name, scope, is);
            };
            if Self::guard_active(&inst, name, g) {
                return self.read_property(&inst, name, scope, is);
            }
            Self::guard_set(&inst, name, g, true);
            let r = self.read_property(&inst, name, scope, is);
            Self::guard_set(&inst, name, g, false);
            return r;
        }
        if !is {
            match info {
                Some(info) if info.ty.is_some() => self.plain_error(format!(
                    "Typed property {}::${} must not be accessed before initialization",
                    crate::class::class_by_id(info.ce).name.c_str(),
                    name.to_string_lossy()
                )),
                // `unset()` on an untyped slot makes it an undefined property
                _ => self.undefined_property(o, name),
            }
        }
        Zval::Null
    }

    /// `info` is the declared slot the lookup found, if any: an uninitialized
    /// typed property is an error, an untyped one an undefined property.
    fn read_property_magic(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        is: bool,
        _declared: bool,
        info: Option<&PropInfoRef>,
    ) -> Zval {
        let ce = o.ce().clone();
        if is && let Some(isset) = ce.magic.isset.clone() {
            if !Self::guard_active(o, name, GUARD_ISSET) {
                let r =
                    self.call_magic(o, &isset, name, GUARD_ISSET, vec![Zval::Str(name.clone())]);
                match r {
                    Some(v) if ops::truthy(&v) => {}
                    _ => return Zval::Null,
                }
            } else {
                // std_read_property: an active isset guard skips the
                // issetter; with no (or a guarded) __get it falls through
                // to uninit_error, which initializes a lazy object
            }
        }
        if let Some(g) = ce.magic.get.clone()
            && !Self::guard_active(o, name, GUARD_GET)
        {
            let v = self
                .call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())])
                .unwrap_or(Zval::Null);
            // `verify_prop_assignable_by_ref_ex` with the MAGIC_GET
            // context: __get() must return something the unset property's
            // type accepts
            if self.exception.is_none()
                && let Some(info) = info
                && let Some(t) = &info.ty
            {
                let strict = g.op_array().is_some_and(|oa| oa.strict_types);
                let ctx = typecheck::TypeCtx {
                    scope: Some(o.ce().id),
                    called: None,
                    strict,
                    internal: None,
                    declared: None,
                };
                if t.mask & crate::types::mask::MIXED == 0 && !self.type_accepts(&v, t, &ctx) {
                    // a weakly coercible scalar is converted to the
                    // declared type (`verify_prop_assignable_by_ref_ex`
                    // coerces through i_verify_type_assignable_zval)
                    let saved = self.exception.take();
                    let coerced = self.coerce_prop_value_strict(info, t, v.clone(), strict);
                    self.exception = saved;
                    match coerced {
                        Some(nv) => return nv,
                        None => {
                            self.type_error(format!(
                                    "Value of type {} returned from {}::__get() must be compatible with unset property {}::${} of type {}",
                                    v.type_name(),
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy(),
                                    t.to_string_plain()
                                ));
                            return Zval::Null;
                        }
                    }
                }
            }
            return v;
        }
        // magic accessors examined the object without initializing it; the
        // lazy property still does (std_read_property uninit_error)
        self.read_uninit_prop(o, name, None, is, info)
    }

    // ---- write -------------------------------------------------------------------------------

    /// ASSIGN_OBJ still writes the undefined CV's null value when its
    /// warning handler throws. Complete ordinary writes without invoking
    /// a hook, lazy initializer or magic setter under a pending exception.
    #[cold]
    pub(in crate::vm) fn finish_undefined_property_write(&mut self, fi: usize, op: &Op) {
        let Zval::Str(name) = self.rd_is(fi, op.op2) else {
            return;
        };
        let object = match op.op1 {
            Operand::Unused => self.frames[fi].this.clone(),
            Operand::Cv(_) | Operand::Tmp(_) => match self.rd_is(fi, op.op1) {
                Zval::Obj(o) => Some(o),
                _ => None,
            },
            _ => None,
        };
        let Some(o) = object else { return };
        let ce = o.ce();
        let scope = self.scope_of(fi);
        let ordinary = ce.plain_dynamic_properties
            && o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0
            && match self.prop_lookup_inner(ce, &name, scope.as_ref(), true) {
                // Visibility and type checks still run. An access error
                // chains the warning handler's exception as its previous.
                PropLookup::Slot(i, _) => {
                    ce.magic.set.is_none() || o.slot_flag(i) & SLOT_UNSET == 0
                }
                PropLookup::Wrong(_) => ce.magic.set.is_none(),
                PropLookup::Dynamic => {
                    !ce.props.contains_key(&name)
                        && (o
                            .dyn_props
                            .borrow()
                            .as_ref()
                            .is_some_and(|table| table.find_str_pos(&name).is_some())
                            || (ce.magic.set.is_none() && allows_dynamic(ce)))
                }
                PropLookup::Hooked(_) => false,
            };
        if ordinary {
            self.write_property(fi, &o, &name, Zval::Null);
        }
        o.drop_borrow();
    }

    /// `std_write_property`. Returns the assigned value.
    pub fn write_property(&mut self, fi: usize, o: &ZObj, name: &ZStr, v: Zval) -> Option<Zval> {
        self.write_property_at_site(fi, o, name, v, 0)
    }

    pub(in crate::vm) fn write_property_at_site(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        site: u32,
    ) -> Option<Zval> {
        let scope = self.scope_of(fi);
        let strict = self.frame_strict(fi);
        self.write_property_with_site(o, name, v, scope.as_ref(), strict, Some((fi, site)))
    }

    pub fn write_property_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
    ) -> Option<Zval> {
        self.write_property_with_site(o, name, v, scope, strict, None)
    }

    fn write_property_with_site(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
        site: Option<(usize, u32)>,
    ) -> Option<Zval> {
        let v = v.unref();
        if let Some(r) = crate::builtins::classes::write_property_hook(self, o, name, &v) {
            return r;
        }
        let ce = o.ce();
        // For an initialized proxy whose real instance's __set guard is set,
        // we are inside a recursive call from it: forward directly so it is
        // not re-entered (GH-21478).
        if ce.magic.set.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_SET)
        {
            return self.write_property_scoped(&inst, name, v, scope, strict);
        }
        let silent = ce.magic.set.is_some();
        match self.prop_lookup_inner(ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                let cur_undef = o.props.borrow()[i].is_undef();
                // an uninitialized lazy slot behaves like an unset one for
                // __set(): the guard runs first (std_write_property)
                let lazy_undef = cur_undef && crate::builtins::lazy::must_init(o);
                if ((cur_undef && o.slot_flag(i) & SLOT_UNSET != 0)
                    || (lazy_undef && !Self::guard_active(o, name, GUARD_SET)))
                    && let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    // a lazy property reached through __set() becomes a
                    // plain slot write; an initialized proxy keeps its
                    // slots lazy so they keep forwarding
                    if crate::builtins::lazy::is_lazy_uninit(o) {
                        o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                    }
                    return Some(v);
                }
                // std_write_property's lazy_init: a declared slot that
                // still carries IS_PROP_LAZY initializes the object, then the
                // write is retried on the real instance
                if cur_undef
                    && crate::builtins::lazy::must_init(o)
                    && Self::private_slot_in_scope(o, &info, scope)
                    && Self::slot_lazy(o, &info)
                {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    return self.forward_lazy_write(&inst, name, v, scope, strict, true);
                }
                if !self.check_write_visibility(&info, ce, name, scope, o, i)? {
                    return None;
                }
                let v = match &info.ty {
                    Some(_) if accepts_declared_value(&info, &v) => v,
                    Some(t) => {
                        // `std_write_property` ADDREFs across type
                        // verification so `__toString()` cannot free the object
                        // out from under the write
                        let before = o.refcount();
                        let v = self.coerce_prop_value_strict(&info, t, v, strict)?;
                        if self.object_released(o, before) {
                            let decl = crate::class::class_by_id(info.ce);
                            self.plain_error(format!(
                                "Object was released while assigning to property {}::${}",
                                decl.name.c_str(),
                                name.to_string_lossy()
                            ));
                            return None;
                        }
                        v
                    }
                    None => v,
                };
                if let Some((fi, site)) = site {
                    // Only a successful type check can authorize this exact
                    // class. A failed write leaves the previous proof intact.
                    let verified_class = match &v {
                        Zval::Obj(value) => Some(value.ce().id),
                        _ => None,
                    };
                    self.cache_property_write(fi, site, o, scope, &info, verified_class);
                }
                if info.is_readonly() {
                    o.set_slot_flag(i, SLOT_RO_INIT);
                }
                o.clear_slot_flag(i, SLOT_UNSET | SLOT_REINIT);
                if crate::builtins::lazy::is_lazy_uninit(o) {
                    o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                }
                // A plain slot with no displaced callback can commit under
                // one borrow. Keep aliases and native validation on the
                // ordinary assignment path, including its old-value lifetime.
                if !ce.has_internal_handlers && !v.is_ref() {
                    let mut props = o.props.borrow_mut();
                    if execute::slot_is_safe_overwrite(&props[i]) {
                        props[i] = v.clone();
                        return Some(v);
                    }
                }
                // xsl_objects_write_property_with_validation: validate *after*
                // the typed slot coerced the value, then put the old one back
                #[cfg(feature = "ext-xsl")]
                let old = o.props.borrow()[i].clone();
                // the guard must drop before write_property_rejected re-borrows
                let r = self.assign_to_declared_slot(o, i, v);
                #[cfg(feature = "ext-xsl")]
                if crate::builtins::xsl::write_property_rejected(self, o, name, i) {
                    let rejected = std::mem::replace(&mut o.props.borrow_mut()[i], old);
                    drop(rejected);
                    return None;
                }
                Some(r)
            }
            PropLookup::Dynamic => {
                let position = o
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .and_then(|d| d.find_str_pos(name));
                if let Some(position) = position {
                    let _keep = Keep::obj(o.clone());
                    return Some(self.assign_to_dynamic_slot(o, position, v));
                }
                if let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    return Some(v);
                }
                if crate::builtins::lazy::must_init(o) {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    let guarded = ce.magic.set.is_some();
                    return self.forward_lazy_write(&inst, name, v, scope, strict, guarded);
                }
                if !self.check_dynamic_creation(o, name)? {
                    return None;
                }
                crate::builtins::lazy::freeze_props(o);
                let mut d = o.dyn_props.borrow_mut();
                let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
                d.set(Key::Str(name.clone()), v.clone());
                Some(v)
            }
            PropLookup::Hooked(info) => self.write_hooked_property(o, &info, name, v, scope, site),
            PropLookup::Wrong(info) => {
                if let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    return Some(v);
                }
                self.bad_property_access(&info, ce, name);
                None
            }
        }
    }

    /// Dynamic property creation checks/deprecation. Ok(false) = error.
    pub(super) fn check_dynamic_creation(&mut self, o: &ZObj, name: &[u8]) -> Option<bool> {
        let ce = o.ce().clone();
        if ce.flags & crate::class::cflags::READONLY != 0
            || ce.is_enum()
            || ce.flags & crate::class::cflags::NO_DYNAMIC_PROPERTIES != 0
        {
            self.plain_error(format!(
                "Cannot create dynamic property {}::${}",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
            return Some(false);
        }
        if !allows_dynamic(&ce) {
            // `deprecated_dynamic_property` ADDREFs, then throws if the
            // handler released the last user reference
            let before = o.refcount();
            self.deprecated(format!(
                "Creation of dynamic property {}::${} is deprecated",
                String::from_utf8_lossy(crate::builtins::var::display_class_name(o)),
                String::from_utf8_lossy(name)
            ));
            if self.exception.is_some() {
                return None;
            }
            if self.object_released(o, before) {
                self.plain_error(format!(
                    "Cannot create dynamic property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
        }
        Some(true)
    }

    /// The caller holds one `Rc` as the guard PHP's `GC_ADDREF` is. A drop
    /// during the callback that leaves only that guard means the object was
    /// released (`GC_DELREF == 0`).
    fn object_released(&self, o: &ZObj, before: usize) -> bool {
        let after = o.refcount();
        after < before && after == 1
    }

    /// Dynamic property creation during unserialize (`process_nested_object_data`).
    pub(crate) fn check_dynamic_creation_unser(&mut self, o: &ZObj, name: &[u8]) -> Option<bool> {
        // object_properties_load reports a property_info it looked up, which
        // is WRONG_PROPERTY_INFO (printed as an empty name) for a name
        // that is not declared; the "::$1" form comes from the integer-key
        // branch, which passes the key through raw.
        let ce = o.ce().clone();
        if ce.flags & crate::class::cflags::READONLY != 0
            || ce.is_enum()
            || ce.flags & crate::class::cflags::NO_DYNAMIC_PROPERTIES != 0
        {
            self.plain_error(format!(
                "Cannot create dynamic property {}::${}",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
            return Some(false);
        }
        if !allows_dynamic(&ce) {
            self.deprecated(format!(
                "Creation of dynamic property {}::${} is deprecated",
                String::from_utf8_lossy(crate::builtins::var::display_class_name(o)),
                String::from_utf8_lossy(name)
            ));
            if self.exception.is_some() {
                return None;
            }
        }
        Some(true)
    }

    // ---- isset / unset --------------------------------------------------------------------------

    /// `has_property` with `PROPERTY_EXISTS`: a declared property counts
    /// even when its value is null (array.c:4700 does the EXISTS check first).
    pub fn property_exists_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if let Some(r) = crate::builtins::classes::property_exists_hook(self, o, name) {
            return r;
        }
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope) {
            PropLookup::Slot(..) | PropLookup::Hooked(_) => true,
            PropLookup::Dynamic => o
                .dyn_props
                .borrow()
                .as_ref()
                .is_some_and(|d| d.query_str(name, |_| ()).is_some()),
            PropLookup::Wrong(_) => false,
        }
    }

    /// `std_has_property`.
    pub fn isset_property(&mut self, fi: usize, o: &ZObj, name: &ZStr, check_empty: bool) -> bool {
        let scope = self.scope_of(fi);
        self.isset_property_scoped(o, name, scope.as_ref(), check_empty)
    }

    pub fn isset_property_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        check_empty: bool,
    ) -> bool {
        if plain_stdclass(o) {
            let value = if name.first() == Some(&0) {
                None
            } else {
                o.dyn_props
                    .borrow()
                    .as_ref()
                    .and_then(|props| props.query_str(name, Zval::clone))
            };
            return if check_empty {
                !value.is_some_and(|value| self.is_true(&value.deref()))
            } else {
                value.is_some_and(|value| !value.deref().is_null())
            };
        }
        if let Some(r) = crate::builtins::classes::isset_property_hook(self, o, name, check_empty) {
            return r;
        }
        let ce = o.ce().clone();
        // an initialized proxy forwards into the instance's own __isset guard
        // (`std_has_property` lazy_init; the instance guard is re-set so
        // its recursive `isset($this->$name)` does not re-enter __isset)
        if ce.magic.isset.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_ISSET)
        {
            return self.isset_property_scoped(&inst, name, scope, check_empty);
        }
        let found = match self.prop_lookup_inner(&ce, name, scope, true) {
            PropLookup::Slot(i, info) => {
                let v = o.props.borrow()[i].clone();
                if !v.is_undef() {
                    Some(v.deref())
                } else {
                    let lazy = Self::must_init_slot(o, Some(&info));
                    if (lazy || o.slot_flag(i) & SLOT_UNSET != 0)
                        && ce.magic.isset.is_some()
                        && !Self::guard_active(o, name, GUARD_ISSET)
                    {
                        // magic isset runs before the lazy initialization
                        let v = self.call_magic(
                            o,
                            &ce.magic.isset.clone().unwrap(),
                            name,
                            GUARD_ISSET,
                            vec![Zval::Str(name.clone())],
                        );
                        let set = v.is_some_and(|v| self.is_true(&v));
                        if !set {
                            return check_empty;
                        }
                        if check_empty {
                            return match ce.magic.get.clone() {
                                Some(g) => {
                                    let v = self.call_magic(
                                        o,
                                        &g,
                                        name,
                                        GUARD_GET,
                                        vec![Zval::Str(name.clone())],
                                    );
                                    !v.is_some_and(|v| self.is_true(&v))
                                }
                                // no __get: `retval` stays uninitialized, which
                                // empty() sees as an empty value
                                // (object_handlers.c:928)
                                None => true,
                            };
                        }
                        return true;
                    }
                    if lazy {
                        let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                            return false;
                        };
                        // retry with the same guards, so the instance's own
                        // __isset is not re-entered (std_has_property)
                        let set_guard = Self::guard_active(o, name, GUARD_ISSET);
                        let get_guard = Self::guard_active(o, name, GUARD_GET);
                        if !set_guard && !get_guard {
                            return self.isset_property_scoped(&inst, name, scope, check_empty);
                        }
                        if set_guard && !Self::guard_active(&inst, name, GUARD_ISSET) {
                            Self::guard_set(&inst, name, GUARD_ISSET, true);
                        }
                        if get_guard && !Self::guard_active(&inst, name, GUARD_GET) {
                            Self::guard_set(&inst, name, GUARD_GET, true);
                        }
                        let r = self.isset_property_scoped(&inst, name, scope, check_empty);
                        if get_guard {
                            Self::guard_set(&inst, name, GUARD_GET, false);
                        }
                        if set_guard {
                            Self::guard_set(&inst, name, GUARD_ISSET, false);
                        }
                        return r;
                    }
                    if o.slot_flag(i) & SLOT_UNSET == 0 {
                        return check_empty;
                    }
                    None
                }
            }
            PropLookup::Dynamic => o
                .dyn_props
                .borrow()
                .as_ref()
                .and_then(|d| d.query_str(name, Zval::clone))
                .map(|v| v.deref()),
            PropLookup::Hooked(info) => {
                // `std_has_property` runs the get hook *without* a
                // lazy_init first: a ghost whose hook never touches its own
                // backing slot stays uninitialized by isset()
                // isset()/empty() run the get hook (not guarded, unlike
                // read_property), and only a property without one falls back
                // to its backing slot
                if info.hooks[0].is_none() {
                    if info.is_virtual() {
                        self.plain_error(format!(
                            "Property {}::${} is write-only",
                            o.class_name().c_str(),
                            name.to_string_lossy()
                        ));
                        return false;
                    }
                } else if self.in_property_hook(o, name, false) {
                    // inside this property's own hook, `call_get_hook`
                    // falls back to the backing slot rather than re-entering
                    let i = info.slot as usize;
                    let v = o.props.borrow()[i].clone();
                    return !v.is_undef() && !v.deref().is_null();
                } else {
                    let g = info.hooks[0].clone();
                    let Some(v) = self.call_method_func(o.clone(), g.unwrap(), Vec::new()) else {
                        return false;
                    };
                    if self.exception.is_some() {
                        return false;
                    }
                    return if check_empty {
                        !self.is_true(&v)
                    } else {
                        !v.deref().is_null()
                    };
                }
                // the backing slot (`goto try_again`)
                let i = info.slot as usize;
                let v = o.props.borrow()[i].clone();
                return !v.is_undef() && !v.deref().is_null();
            }
            PropLookup::Wrong(_) => None,
        };
        if let Some(v) = found {
            return if check_empty {
                !self.is_true(&v)
            } else {
                !v.is_null()
            };
        }
        if let Some(is) = ce.magic.isset.clone()
            && !Self::guard_active(o, name, GUARD_ISSET)
        {
            let r = self.call_magic(o, &is, name, GUARD_ISSET, vec![Zval::Str(name.clone())]);
            let set = r.is_some_and(|v| self.is_true(&v));
            if !set {
                return check_empty;
            }
            if check_empty {
                if let Some(g) = ce.magic.get.clone()
                    && !Self::guard_active(o, name, GUARD_GET)
                {
                    let v = self.call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())]);
                    return !v.is_some_and(|v| self.is_true(&v));
                }
                // no __get: the result stays uninitialized, so empty()
                // sees an empty value (object_handlers.c:928)
                return true;
            }
            return true;
        }
        if crate::builtins::lazy::must_init(o) {
            let set_guard = Self::guard_active(o, name, GUARD_ISSET);
            let get_guard = Self::guard_active(o, name, GUARD_GET);
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return false;
            };
            let retry = |vm: &mut Self| vm.isset_property_scoped(&inst, name, scope, check_empty);
            if !set_guard && !get_guard {
                return retry(self);
            }
            if set_guard && !Self::guard_active(&inst, name, GUARD_ISSET) {
                Self::guard_set(&inst, name, GUARD_ISSET, true);
            }
            if get_guard && !Self::guard_active(&inst, name, GUARD_GET) {
                Self::guard_set(&inst, name, GUARD_GET, true);
            }
            let r = retry(self);
            if get_guard {
                Self::guard_set(&inst, name, GUARD_GET, false);
            }
            if set_guard {
                Self::guard_set(&inst, name, GUARD_ISSET, false);
            }
            return r;
        }
        check_empty
    }

    /// `std_unset_property`.
    pub fn unset_property(&mut self, fi: usize, o: &ZObj, name: &ZStr) {
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "modify a property");
            return;
        }
        if crate::builtins::classes::unset_property_hook(self, o, name) {
            return;
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        // an initialized proxy forwards into the instance's own __unset
        if ce.magic.unset.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_UNSET)
        {
            let fi = self.frames.len() - 1;
            self.unset_property_at(&inst, name, scope.as_ref(), fi);
            return;
        }
        self.unset_property_at(o, name, scope.as_ref(), fi);
    }

    /// The body of `std_unset_property` (also used for proxy forwarding).
    fn unset_property_at(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        fi: usize,
    ) {
        let _ = fi;
        let ce = o.ce().clone();
        let silent = ce.magic.unset.is_some();
        match self.prop_lookup_inner(&ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                let undef = o.props.borrow()[i].is_undef();
                // a lazy slot under __unset() becomes a plain unset slot
                if undef && o.slot_flag(i) & SLOT_UNSET != 0 {
                    o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                }
                if undef
                    && o.slot_flag(i) & SLOT_UNSET != 0
                    && let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                if undef && crate::builtins::lazy::must_init(o) && Self::slot_lazy(o, &info) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return;
                    };
                    self.unset_property_at(&inst, name, scope, fi);
                    return;
                }
                let decl = crate::class::class_by_id(info.ce);
                if info.is_readonly() {
                    let sf = o.slot_flag(i);
                    let reinit = sf & SLOT_REINIT != 0;
                    let initialized = (!undef || sf & SLOT_RO_INIT != 0) && !reinit;
                    if initialized {
                        self.plain_error(format!(
                            "Cannot unset readonly property {}::${}",
                            decl.name.c_str(),
                            info.name.to_string_lossy()
                        ));
                        return;
                    }
                }
                if !Self::has_set_access(&info, scope) {
                    self.asymmetric_visibility_error(&info, "unset", scope);
                    return;
                }
                let old = std::mem::take(&mut o.props.borrow_mut()[i]);
                if let Zval::Ref(r) = &old {
                    crate::object::release_property_source(r, &info);
                }
                o.set_slot_flag(i, SLOT_UNSET);
                o.set_flag(crate::object::oflags::HAS_UNSET_PROP);
                let defined = !old.is_undef();
                // the slot is already undef, but HASH_FLAG_HAS_EMPTY_IND is
                // stored only after zval_ptr_dtor. Destructors of the value
                // must run before that, while the empty slot still counts
                drop(old);
                if defined && o.flags() & crate::object::oflags::PROPS_REBUILT != 0 {
                    if crate::object::dtors_pending() {
                        self.run_dtors();
                    }
                    o.set_flag(crate::object::oflags::PROPS_EMPTY_IND);
                }
            }
            PropLookup::Dynamic => {
                if crate::builtins::classes::unset_property_hook(self, o, name) {
                    return;
                }
                let removed = {
                    let mut d = o.dyn_props.borrow_mut();
                    d.as_mut().and_then(|d| d.remove(&Key::Str(name.clone())))
                };
                if removed.is_some() {
                    #[cfg(all(unix, feature = "ext-ev"))]
                    crate::builtins::ev::notify_dynamic_property_removed(o, name);
                    drop(removed);
                    return;
                }
                if let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                if crate::builtins::lazy::must_init(o) {
                    let guard = Self::guard_active(o, name, GUARD_UNSET);
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return;
                    };
                    if !guard {
                        self.unset_property_at(&inst, name, scope, fi);
                        return;
                    }
                    if !Self::guard_active(&inst, name, GUARD_UNSET) {
                        Self::guard_set(&inst, name, GUARD_UNSET, true);
                        self.unset_property_at(&inst, name, scope, fi);
                        Self::guard_set(&inst, name, GUARD_UNSET, false);
                    }
                }
            }
            PropLookup::Hooked(_) => {
                self.plain_error(format!(
                    "Cannot unset hooked property {}::${}",
                    ce.name.c_str(),
                    name.to_string_lossy()
                ));
            }
            PropLookup::Wrong(info) => {
                if let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                self.bad_property_access(&info, &ce, name);
            }
        }
    }
}
