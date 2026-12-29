//! ArrayAccess handlers for object dimensions.

use crate::object::ZObj;
use crate::vm::paths::FetchMode;
use crate::vm::{Vm, ops};
use crate::zval::Zval;

impl Vm<'_> {
    pub(crate) fn array_access_get(&mut self, o: &ZObj, d: &Zval, is: bool) -> Zval {
        if let Some(r) = crate::builtins::classes::dim_read_hook(self, o, d, is) {
            return r;
        }
        if is && let Some(r) = crate::builtins::spl_array::read_dim_is(self, o, d) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return Zval::Undef;
        }
        if is {
            let e =
                self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![d.clone()]);
            match e {
                Some(v) if ops::truthy(&v) => {}
                _ => return Zval::Null,
            }
        }
        self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d.clone()])
            .map(|v| v.deref())
            .unwrap_or(Zval::Undef)
    }

    /// offsetGet for a W/RW fetch: keeps references; notices on temporaries.
    /// `d` is None for a missing offset (`$a[] = ...`), which handlers see as
    /// a NULL `zval *offset`.
    pub(crate) fn array_access_get_w(
        &mut self,
        o: &ZObj,
        d: Option<&Zval>,
        mode: FetchMode,
    ) -> Zval {
        if let Some(r) = crate::builtins::classes::dim_write_fetch_hook(self, o, d, mode) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return Zval::Undef;
        }
        let d = d.cloned().unwrap_or(Zval::Null);
        let r = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d]);
        match r {
            None => Zval::Undef,
            Some(Zval::Ref(r)) => Zval::Ref(r),
            Some(v) => {
                // the notice fires for every write mode including BP_VAR_UNSET
                if !matches!(v, Zval::Obj(_)) {
                    self.notice(format!(
                        "Indirect modification of overloaded element of {} has no effect",
                        o.class_name().c_str()
                    ));
                }
                v
            }
        }
    }

    pub(crate) fn array_access_set(&mut self, o: &ZObj, d: Option<Zval>, v: Zval) {
        if crate::builtins::classes::dim_write_hook(self, o, d.as_ref(), &v) {
            return;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return;
        }
        let _ = self.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"offsetset",
            vec![d.unwrap_or(Zval::Null), v],
        );
    }

    pub(crate) fn array_access_isset(&mut self, o: &ZObj, d: &Zval, empty: bool) -> bool {
        if let Some(r) = crate::builtins::classes::dim_isset_hook(self, o, d, empty) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return false;
        }
        let e = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![d.clone()]);
        let exists = e.is_some_and(|v| ops::truthy(&v));
        if !empty {
            return exists;
        }
        if !exists {
            return true;
        }
        let v = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d.clone()]);
        !v.is_some_and(|v| ops::truthy(&v))
    }

    pub(crate) fn array_access_unset(&mut self, o: &ZObj, d: &Zval) {
        if crate::builtins::classes::dim_unset_hook(self, o, d) {
            return;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return;
        }
        let _ = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetunset", vec![d.clone()]);
    }
}
