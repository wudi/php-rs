//! Property locations, reference binding and read-modify-write operations.

use super::PropLookup;
use super::hooks::GUARD_GET;
use crate::array::{BoxArray, Key, ZArray};
use crate::class::PropInfoRef;
use crate::object::{SLOT_RO_INIT, SLOT_UNSET, ZObj};
use crate::vm::Vm;
use crate::vm::paths::{self, FetchMode, Keep, Loc};
use crate::zval::{ZRef, ZStr, Zval};

impl Vm<'_> {
    pub(crate) fn write_property_ref(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        r: ZRef,
    ) -> Option<Zval> {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            let old = std::mem::replace(&mut o.props.borrow_mut()[slot], Zval::Ref(r.clone()));
            drop(old);
            return Some(r.get());
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope.as_ref()) {
            PropLookup::Slot(i, info) => {
                if info.is_readonly() {
                    let decl = crate::class::class_by_id(info.ce);
                    self.plain_error(format!(
                        "Cannot indirectly modify readonly property {}::${}",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                if !self.check_write_visibility(&info, &ce, name, scope.as_ref(), o, i)? {
                    return None;
                }
                if let Some(t) = &info.ty {
                    let v = r.get();
                    let nv = self.coerce_prop_value_strict(&info, t, v, self.frame_strict(fi))?;
                    r.set(nv);
                    r.bind_property_source(&info);
                }
                if info.is_readonly() {
                    o.set_slot_flag(i, SLOT_RO_INIT);
                }
                let old = std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Ref(r.clone()));
                if let Zval::Ref(previous) = &old
                    && !ZRef::ptr_eq(previous, &r)
                {
                    crate::object::release_property_source(previous, &info);
                }
                drop(old);
                Some(r.get())
            }
            // a hooked property has no bindable slot: read_property's value
            // cannot be the target of the reference (`execute.c:3678`)
            PropLookup::Hooked(info) => {
                if !self.in_property_hook(o, name, true) {
                    let n = info.name.clone();
                    self.read_hooked_property(o, &info, &n, false);
                    if self.exception.is_some() {
                        return None;
                    }
                }
                self.plain_error("Cannot assign by reference to overloaded object");
                None
            }
            _ => {
                if !self.check_dynamic_creation(o, name)? {
                    return None;
                }
                let mut d = o.dyn_props.borrow_mut();
                let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
                d.set(Key::Str(name.clone()), Zval::Ref(r.clone()));
                Some(r.get())
            }
        }
    }

    /// `get_property_ptr_ptr` for W/RW/UNSET fetch chains.
    pub(crate) fn property_location(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> Loc {
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "modify a property");
            return Loc::Err;
        }
        // handlers that implement get_property_ptr_ptr themselves
        if let Some(loc) = crate::builtins::classes::property_location_hook(self, o, name, mode) {
            return loc;
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            return Loc::Ptr(paths::follow_declared(o, slot, keep));
        }
        crate::builtins::classes::property_ptr_hook(self, o, name);
        if self.exception.is_some() || self.bailout {
            return Loc::Err;
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope.as_ref()) {
            PropLookup::Slot(i, info) => {
                // a hooked property resolves through read_property, which runs
                // the get hook instead of exposing the backing slot
                // (object_handlers.c:814)
                if info.has_hooks() {
                    if mode == FetchMode::Ref {
                        return self.hooked_ref_location(o, &info);
                    }
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::W && !matches!(v, Zval::Obj(_)) {
                        self.plain_error(format!(
                            "Indirect modification of {}::${} is not allowed",
                            ce.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                // `@virtual` properties have no backing slot: get_property_ptr_ptr
                // returns NULL and everything goes through read_property
                if info.is_virtual()
                    && info.hooks[0].is_none()
                    && info.hooks[1].is_none()
                    && let Some(cur) =
                        crate::builtins::classes::read_property_hook(self, o, name, false)
                {
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    return Loc::Temp(cur);
                }
                let undef = o.props.borrow()[i].is_undef();
                if undef {
                    let was_unset = o.slot_flag(i) & SLOT_UNSET != 0;
                    // a lazy slot initializes the object before __get() sees
                    // it (std_get_property_ptr_ptr calls lazy_init first)
                    if Self::must_init_slot(o, Some(&info)) {
                        let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                            return Loc::Err;
                        };
                        if ZObj::ptr_eq(&inst, o) {
                            return self.property_location(fi, o, name, mode, keep);
                        }
                        keep.push(Keep::obj(inst.clone()));
                        // same IN_GET hand-off as the dynamic branch below
                        let guard = ce.magic.get.is_some()
                            && Self::guard_active(o, name, GUARD_GET)
                            && !Self::guard_active(&inst, name, GUARD_GET);
                        if guard {
                            Self::guard_set(&inst, name, GUARD_GET, true);
                        }
                        let loc = self.property_location(fi, &inst, name, mode, keep);
                        if guard {
                            Self::guard_set(&inst, name, GUARD_GET, false);
                        }
                        return loc;
                    }
                    if (info.ty.is_none() || was_unset)
                        && ce.magic.get.is_some()
                        && !Self::guard_active(o, name, GUARD_GET)
                    {
                        let quiet = mode == FetchMode::RwQuiet;
                        return self.magic_get_for_write(o, name, quiet);
                    }
                    // a private slot from another scope is not this object's
                    // storage; the magic/visibility path handles it
                    if undef && !Self::private_slot_in_scope(o, &info, scope.as_ref()) {
                        if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                            let quiet = mode == FetchMode::RwQuiet;
                            return self.magic_get_for_write(o, name, quiet);
                        }
                        if mode == FetchMode::Unset {
                            return Loc::Stop;
                        }
                        return Loc::Temp(o.props.borrow()[i].deref());
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    if mode == FetchMode::Rw && info.ty.is_some() {
                        let decl = crate::class::class_by_id(info.ce);
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            decl.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                }
                if info.is_readonly() || !Self::has_set_access(&info, scope.as_ref()) {
                    let initialized = !undef || o.slot_flag(i) & SLOT_RO_INIT != 0;
                    let cur = o.props.borrow()[i].deref();
                    if mode == FetchMode::RwQuiet {
                        return Loc::Temp(cur);
                    }
                    if mode == FetchMode::Unset && !initialized {
                        return Loc::Stop;
                    }
                    if matches!(cur, Zval::Obj(_)) {
                        return Loc::Temp(cur);
                    }
                    let decl = crate::class::class_by_id(info.ce);
                    if info.is_readonly() {
                        self.plain_error(format!(
                            "Cannot indirectly modify readonly property {}::${}",
                            decl.name.c_str(),
                            name.to_string_lossy()
                        ));
                    } else {
                        self.asymmetric_visibility_error(
                            &info,
                            "indirectly modify",
                            scope.as_ref(),
                        );
                    }
                    return Loc::Err;
                }
                if undef {
                    if let Some(t) = &info.ty {
                        match mode {
                            // get_property_ptr_ptr never reports an
                            // uninitialized typed property
                            FetchMode::RefAssign => {}
                            // FETCH_REF: only a non-nullable type refuses
                            FetchMode::Ref if !t.allows_null() => {
                                self.plain_error(format!(
                                    "Cannot access uninitialized non-nullable property {}::${} by reference",
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy()
                                ));
                                return Loc::Err;
                            }
                            FetchMode::Ref => {
                                let old =
                                    std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Null);
                                drop(old);
                            }
                            // typed: auto-init to array only if the type accepts arrays
                            _ if t.mask
                                & (crate::types::mask::ARRAY | crate::types::mask::MIXED)
                                == 0 =>
                            {
                                // `std_get_property_ptr_ptr` promotes only
                                // when the type allows arrays (`check_type_array_assignable`)
                                if t.mask & crate::types::mask::NULL != 0 || mode == FetchMode::W {
                                    crate::vm::typecheck::auto_init_array_error(self, &info);
                                    return Loc::Err;
                                }
                                self.plain_error(format!(
                                    "Typed property {}::${} must not be accessed before initialization",
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy()
                                ));
                                return Loc::Err;
                            }
                            _ => {}
                        }
                    } else if mode == FetchMode::Rw || mode == FetchMode::RwQuiet {
                        // a compound write reads BP_VAR_RW too, so an unset
                        // plain slot warns as well. The handler may store a
                        // value; only a slot it left undefined becomes null
                        self.undefined_property(o, name);
                        if self.exception.is_some() {
                            return Loc::Err;
                        }
                        if o.props.borrow()[i].is_undef() {
                            o.props.borrow_mut()[i] = Zval::Null;
                        }
                    }
                }
                // a hooked property resolves through read_property, which
                // follows the get hook instead of exposing a slot
                if info.hooks[0].is_some() || info.hooks[1].is_some() {
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::RefAssign {
                        // get_property_ptr_ptr(BP_VAR_W) gives up on a hooked
                        // property and read_property's value is not bindable
                        // (execute.c:3678) -- but the get hook still runs
                        self.plain_error("Cannot assign by reference to overloaded object");
                        return Loc::Err;
                    }
                    if !matches!(v, Zval::Obj(_)) {
                        self.plain_error(format!(
                            "Indirect modification of {}::${} is not allowed",
                            ce.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                if mode != FetchMode::Unset && info.ty.is_some() {
                    keep.push(Keep::Prop(info.clone()));
                }
                Loc::Ptr(paths::follow_declared(o, i, keep))
            }
            PropLookup::Dynamic => {
                let has = o
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .is_some_and(|d| d.query_str(name, |_| ()).is_some());
                if has {
                    let position = o
                        .dyn_props
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .find_str_pos(name)
                        .unwrap();
                    return Loc::Ptr(paths::follow_dynamic(o, position, keep));
                }
                // `read_property` handlers own names they expose but that have
                // no storage (DateInterval's fields): writes go through
                // `write_property` instead of creating a dynamic property
                if let Some(cur) =
                    crate::builtins::classes::read_property_hook(self, o, name, false)
                {
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    return Loc::Temp(cur);
                }
                // An initialized proxy hands the pointer request to its real
                // instance, which then runs its own __get/__set; the proxy's
                // own magic methods are never reached from here (GH-21478).
                if let Some(inst) = self.lazy_proxy_instance(o)
                    && ce.magic.get.is_some()
                    && (Self::guard_active(&inst, name, GUARD_GET) || ce.magic.set.is_some())
                {
                    // `std_get_property_ptr_ptr` passes its own IN_GET
                    // guard on to the instance: the instance's __get() running
                    // here is a recursive call, so its guard is already set
                    let forward_get = ce.magic.get.is_some()
                        && Self::guard_active(o, name, GUARD_GET)
                        && !Self::guard_active(&inst, name, GUARD_GET);
                    if forward_get {
                        Self::guard_set(&inst, name, GUARD_GET, true);
                    }
                    let v = self.read_property(&inst, name, Some(&ce), false);
                    if forward_get {
                        Self::guard_set(&inst, name, GUARD_GET, false);
                    }
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                    let quiet = mode == FetchMode::RwQuiet;
                    return self.magic_get_for_write(o, name, quiet);
                }
                // std_get_property_ptr_ptr's dynamic branch initializes a
                // lazy object before creating the property
                if crate::builtins::lazy::must_init(o) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return Loc::Err;
                    };
                    keep.push(Keep::obj(inst.clone()));
                    // The IN_GET guard that let us through is set on the
                    // instance too: its own __get() is a recursive call and
                    // must not run again (std_get_property_ptr_ptr).
                    let guard =
                        ce.magic.get.is_some() && !Self::guard_active(&inst, name, GUARD_GET);
                    if guard {
                        Self::guard_set(&inst, name, GUARD_GET, true);
                    }
                    let loc = self.property_location(fi, &inst, name, mode, keep);
                    if guard {
                        Self::guard_set(&inst, name, GUARD_GET, false);
                    }
                    return loc;
                }
                // BP_VAR_UNSET still inserts a null dynamic property, so
                // `unset($a->b->c)` leaves `$a->b` as null. The undefined
                // property warning is R/RW only; the creation deprecation
                // comes from the insert (std_get_property_ptr_ptr).
                match self.check_dynamic_creation(o, name) {
                    Some(true) => {}
                    _ => return Loc::Err,
                }
                if mode == FetchMode::Rw || mode == FetchMode::RwQuiet {
                    self.undefined_property(o, name);
                }
                let position = {
                    let mut properties = o.dyn_props.borrow_mut();
                    properties
                        .get_or_insert_with(|| BoxArray::new(ZArray::new()))
                        .lookup_or_insert(Key::Str(name.clone()), Zval::Null)
                        .0
                };
                Loc::Ptr(paths::dynamic_location(o, position, keep))
            }
            PropLookup::Hooked(info) => {
                if info.is_virtual() {
                    if mode == FetchMode::Ref {
                        return self.hooked_ref_location(o, &info);
                    }
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    return self.hooked_read_result(o, name, mode, v);
                }
                // backed property: inside its own hook the backing slot is
                // addressed directly (`should_call_hook` is false),
                // otherwise read_property runs the hook (object_handlers.c:814)
                if self.in_property_hook(o, name, !matches!(mode, FetchMode::RwQuiet)) {
                    let i = info.slot as usize;
                    return Loc::Ptr(paths::declared_location(o, i, keep));
                }
                // a `&get` hook's reference: bind the backing slot to it so a
                // write through the reference reaches the slot, and the dump
                // shows the slot as a reference (fetch_reference)
                if mode == FetchMode::Ref {
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if let Zval::Ref(r) = &v {
                        r.0.allocation.mark_shared_source();
                        let i = info.slot as usize;
                        let old =
                            std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Ref(r.clone()));
                        drop(old);
                        return Loc::Temp(v);
                    }
                    return self.hooked_read_result(o, name, FetchMode::W, v);
                }
                // read_property runs the get hook; nothing bindable comes
                // back. A `&get` hook's reference is the exception
                // (`fetch_reference`: get_property_ptr_ptr gives up and
                // read_property's result is the reference itself).
                let v = self.read_hooked_property(o, &info, name, false);
                if self.exception.is_some() {
                    return Loc::Err;
                }
                // a hooked property is not read here: get_property_ptr_ptr
                // gives up and the caller's read_property runs the get hook
                // (`execute.c:3614`), so no ZVAL_DEREF of a `&get`
                // reference happens on this path
                if mode == FetchMode::RefAssign {
                    self.plain_error("Cannot assign by reference to overloaded object");
                    return Loc::Err;
                }
                // a `&get` hook's reference is the fetched value itself:
                // `MakeRef` turns it into the slot reference; otherwise the
                // reference is the target of the write, so expose its slot
                if let Zval::Ref(r) = v {
                    // the reference is the write target; ASSIGN_REF binds to
                    // it through the kept slot, so nothing else may hold it
                    return Loc::Ptr(paths::reference_location(r, keep));
                }
                self.hooked_read_result(o, name, mode, v)
            }
            PropLookup::Wrong(info) => {
                if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                    let quiet = mode == FetchMode::RwQuiet;
                    return self.magic_get_for_write(o, name, quiet);
                }
                self.bad_property_access(&info, &ce, name);
                Loc::Err
            }
        }
    }

    /// What `read_property`'s hooked branch leaves for a write-mode fetch
    /// (`object_handlers.c:829`/`:879`): a reference or an object is a
    /// temporary the caller may write through, anything else is the
    /// "Indirect modification" error. Read modes keep the plain value.
    fn hooked_read_result(&mut self, o: &ZObj, name: &ZStr, mode: FetchMode, v: Zval) -> Loc {
        if !matches!(mode, FetchMode::W | FetchMode::Rw | FetchMode::Unset) {
            return Loc::Temp(v);
        }
        if matches!(v, Zval::Obj(_) | Zval::Ref(_)) {
            return Loc::Temp(v);
        }
        self.plain_error(format!(
            "Indirect modification of {}::${} is not allowed",
            o.ce().name.c_str(),
            name.to_string_lossy()
        ));
        Loc::Err
    }

    /// `$x = &$o->p` on a hooked property (FETCH_REF): get_property_ptr_ptr
    /// gives up, so read_property runs the get hook with BP_VAR_W. A `&get`
    /// hook hands its reference back; any other value is the ordinary
    /// write-mode fetch result (`execute.c:3486`).
    fn hooked_ref_location(&mut self, o: &ZObj, info: &PropInfoRef) -> Loc {
        let v = self.read_hooked_property(o, info, &info.name, false);
        if self.exception.is_some() {
            return Loc::Err;
        }
        if info.hooks[0].as_ref().is_some_and(|g| g.returns_ref())
            && let Zval::Ref(r) = v
        {
            return Loc::Temp(Zval::Ref(r));
        }
        self.hooked_read_result(o, &info.name, FetchMode::W, v)
    }

    fn magic_get_for_write(&mut self, o: &ZObj, name: &ZStr, quiet: bool) -> Loc {
        let g = o.ce().magic.get.clone().unwrap();
        let r = self.call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())]);
        match r {
            None => Loc::Err,
            Some(Zval::Ref(r)) => Loc::Temp(Zval::Ref(r)),
            Some(v) => {
                if !quiet && !matches!(v, Zval::Obj(_)) {
                    // `%s` of ZSTR_VAL stops at an embedded NUL
                    self.notice(format!(
                        "Indirect modification of overloaded property {}::${} has no effect",
                        o.class_name().c_str(),
                        name.c_str()
                    ));
                }
                Loc::Temp(v)
            }
        }
    }

    /// `$x = &$o->p` (`FETCH_OBJ_W` with `FETCH_REF`): the slot itself,
    /// plus the typed property that will be bound to the new reference.
    pub(crate) fn property_slot_for_ref(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> (Loc, Option<PropInfoRef>) {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            return (Loc::Ptr(paths::declared_location(o, slot, keep)), None);
        }
        let loc = self.property_location(fi, o, name, mode, keep);
        // property_location follows refs; we need the slot itself
        if let Loc::Ptr(_) = loc {
            // a lazy proxy's own slot is always UNDEF; the reference belongs
            // to the real instance (std_get_property_ptr_ptr -> lazy_init)
            if o.flags() & crate::object::oflags::LAZY_PROXY != 0
                && crate::builtins::lazy::initialized(o)
            {
                let inst = crate::builtins::lazy::get_instance(o);
                keep.push(Keep::obj(inst.clone()));
                return self.property_slot_for_ref(fi, &inst, name, mode, keep);
            }
            let scope = self.scope_of(fi);
            let ce = o.ce().clone();
            // property_location already reported the static-as-instance
            // notice (PHP's get_property_ptr_ptr looks the property up once)
            match self.prop_lookup_inner(&ce, name, scope.as_ref(), true) {
                // a hooked property has no addressable slot: get_property_ptr_ptr
                // gives up and read_property supplies the value, which the
                // caller cannot bind (`execute.c:3678`)
                PropLookup::Slot(_, info) if mode != FetchMode::Ref && info.has_hooks() => {}
                // get_property_ptr_ptr initializes a lazy slot before it hands
                // out a pointer to it
                PropLookup::Slot(i, info) if Self::must_init_slot(o, Some(&info)) => {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return (Loc::Err, None);
                    };
                    if !ZObj::ptr_eq(&inst, o) {
                        keep.push(Keep::obj(inst.clone()));
                        return self.property_slot_for_ref(fi, &inst, name, mode, keep);
                    }
                    return (
                        Loc::Ptr(paths::declared_location(o, i, keep)),
                        info.ty.clone().map(|_| info),
                    );
                }
                PropLookup::Slot(i, info) => {
                    return (
                        Loc::Ptr(paths::declared_location(o, i, keep)),
                        info.ty.clone().map(|_| info),
                    );
                }
                PropLookup::Dynamic => {
                    let position = {
                        let mut properties = o.dyn_props.borrow_mut();
                        properties
                            .get_or_insert_with(|| BoxArray::new(ZArray::new()))
                            .lookup_or_insert(Key::Str(name.clone()), Zval::Null)
                            .0
                    };
                    return (Loc::Ptr(paths::dynamic_location(o, position, keep)), None);
                }
                // a hooked property has no addressable slot of its own; a
                // `&get` hook's Loc::Ptr points into the reference it
                // returned, which is what the caller must bind to. Inside the
                // property's own hook the backing slot is the target
                // (`should_call_hook` is false there).
                PropLookup::Hooked(info)
                    if mode == FetchMode::Ref
                        || (!info.is_virtual() && self.in_property_hook(o, name, true)) =>
                {
                    if !info.is_virtual()
                        && let Loc::Ptr(p) = loc
                    {
                        return (Loc::Ptr(p), info.ty.clone().map(|_| info));
                    }
                }
                PropLookup::Hooked(_) => return (Loc::Stop, None),
                _ => {}
            }
        }
        // an unset typed property answered by `__get()`: the value read_property
        // returned still carries the property's declared type
        // (`std_read_property`'s prop_info argument)
        if mode != FetchMode::Unset
            && matches!(loc, Loc::Temp(_))
            && let Some(me) = {
                let ce = o.ce().clone();
                let scope = self.scope_of(fi);
                match self.prop_lookup(&ce, name, scope.as_ref()) {
                    PropLookup::Slot(_, info) if !info.has_hooks() => Some(info),
                    _ => None,
                }
            }
            && me.ty.is_some()
        {
            return (loc, Some(me));
        }
        (loc, None)
    }

    pub(crate) fn property_compound_assign(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        code: crate::opcode::Opcode,
        v: Zval,
        site: u32,
    ) -> Option<Zval> {
        let mut keep = vec![Keep::obj(o.clone())];
        let scope = self.scope_of(fi);
        let info = match self.prop_lookup(o.ce(), name, scope.as_ref()) {
            PropLookup::Slot(_, i) => {
                self.cache_property_write(fi, site, o, scope.as_ref(), &i, None);
                Some(i)
            }
            _ => None,
        };
        match self.property_location(fi, o, name, FetchMode::RwQuiet, &mut keep) {
            Loc::Ptr(p) => {
                let cur = p.snapshot(self);
                let r = self.binary_op(code, &cur, &v);
                if self.exception.is_some() {
                    return None;
                }
                let typed_ref = keep.iter().rev().find_map(|k| {
                    if let Keep::Ref(r) = k {
                        if p.points_to_reference(r) && r.has_sources() {
                            Some(r.owning_clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                let res = if let Some(ref_obj) = typed_ref {
                    let res = self.assign_to_typed_ref(&ref_obj, r);
                    if self.exception.is_some() {
                        return None;
                    }
                    res
                } else {
                    let r = match info
                        .as_ref()
                        .and_then(|i| i.ty.clone().map(|t| (i.clone(), t)))
                    {
                        Some((i, t)) => {
                            self.coerce_prop_value_strict(&i, &t, r, self.frame_strict(fi))?
                        }
                        None => r,
                    };
                    self.assign_to_slot(p, r)
                };
                Some(res)
            }
            Loc::Temp(cur) => {
                if cur.is_undef() {
                    // resolve_property falls back to read_property for an
                    // undefined property, which warns (BP_VAR_RW) and reads
                    // null; only an uninitialized typed slot refuses
                    if info.is_none() {
                        self.undefined_property(o, name);
                        let r = self.binary_op(code, &Zval::Null, &v);
                        if self.exception.is_some() {
                            return None;
                        }
                        return self.write_property(fi, o, name, r);
                    }
                    let decl = info
                        .as_ref()
                        .map(|i| crate::class::class_by_id(i.ce))
                        .unwrap_or_else(|| o.ce().clone());
                    self.plain_error(format!(
                        "Typed property {}::${} must not be accessed before initialization",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let r = self.binary_op(code, &cur.deref(), &v);
                if self.exception.is_some() {
                    return None;
                }
                self.write_property(fi, o, name, r)
            }
            _ => None,
        }
    }

    pub(crate) fn property_incdec(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        inc: bool,
        pre: bool,
        site: u32,
    ) -> Option<Zval> {
        let mut keep = vec![Keep::obj(o.clone())];
        let scope = self.scope_of(fi);
        let info = match self.prop_lookup(o.ce(), name, scope.as_ref()) {
            PropLookup::Slot(_, i) => {
                self.cache_property_write(fi, site, o, scope.as_ref(), &i, None);
                Some(i)
            }
            _ => None,
        };
        match self.property_location(fi, o, name, FetchMode::RwQuiet, &mut keep) {
            Loc::Ptr(p) => {
                let old = p.snapshot(self);
                let new = if inc {
                    self.increment(&old)
                } else {
                    self.decrement(&old)
                };
                if self.exception.is_some() {
                    return None;
                }
                let typed_ref = keep.iter().rev().find_map(|k| {
                    if let Keep::Ref(r) = k {
                        if p.points_to_reference(r) && r.has_sources() {
                            Some(r.owning_clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                let new = if let Some(r) = typed_ref {
                    self.coerce_ref_incdec(&r, new, inc)?
                } else {
                    match info
                        .as_ref()
                        .and_then(|i| i.ty.clone().map(|t| (i.clone(), t)))
                    {
                        Some((i, t)) => self.coerce_prop_incdec(&i, &t, new, inc)?,
                        None => new,
                    }
                };
                let stored = self.assign_to_slot(p, new);
                Some(if pre { stored } else { old })
            }
            Loc::Temp(cur) => {
                if cur.is_undef() {
                    let decl = info
                        .as_ref()
                        .map(|i| crate::class::class_by_id(i.ce))
                        .unwrap_or_else(|| o.ce().clone());
                    self.plain_error(format!(
                        "Typed property {}::${} must not be accessed before initialization",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let old = cur.deref();
                let new = if inc {
                    self.increment(&old)
                } else {
                    self.decrement(&old)
                };
                // a failed increment leaves the value alone, but the write
                // still runs and its error chains the pending one as
                // `previous` (post_incdec_overloaded_property)
                let new = if self.exception.is_some() {
                    old.clone()
                } else {
                    new
                };
                self.write_property(fi, o, name, new.clone());
                if self.exception.is_some() {
                    return None;
                }
                Some(if pre { new } else { old })
            }
            _ => None,
        }
    }
}
