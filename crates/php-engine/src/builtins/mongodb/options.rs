//! ReadPreference, ReadConcern, WriteConcern, ServerApi, and URI option helpers.

use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::Zval;

use super::exceptions::throw_invalid_arg;
use super::ffi::{
    MONGOC_READ_NEAREST, MONGOC_READ_PRIMARY, MONGOC_READ_PRIMARY_PREFERRED, MONGOC_READ_SECONDARY,
    MONGOC_READ_SECONDARY_PREFERRED, MONGOC_WRITE_CONCERN_W_DEFAULT,
    MONGOC_WRITE_CONCERN_W_MAJORITY, MONGOC_WRITE_CONCERN_W_TAG,
    MONGOC_WRITE_CONCERN_W_UNACKNOWLEDGED, ReadConcern, ReadPrefs, ServerApi, WriteConcern, cstr,
};
use super::{arg, has_arg, new_native_obj};

/* ---------- Native Payloads ---------- */

pub(super) struct ReadPreferenceData {
    pub(super) inner: ReadPrefs,
}
impl NativeData for ReadPreferenceData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct ReadConcernData {
    pub(super) inner: ReadConcern,
}
impl NativeData for ReadConcernData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct WriteConcernData {
    pub(super) inner: WriteConcern,
}
impl NativeData for WriteConcernData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct ServerApiData {
    pub(super) inner: Option<ServerApi>,
}
impl NativeData for ServerApiData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

/* ---------- Allocators & Clone ---------- */

fn native_extra<T: NativeData + 'static>(data: T) -> Extra {
    Extra::Native(Box::new(data))
}

pub(super) fn create_read_preference(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(ReadPreferenceData {
        inner: ReadPrefs::new(MONGOC_READ_PRIMARY),
    })
}
pub(super) fn clone_read_preference(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<ReadPreferenceData, _>(|d| {
        native_extra(ReadPreferenceData {
            inner: d.inner.clone(),
        })
    })
}

pub(super) fn create_read_concern(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(ReadConcernData {
        inner: ReadConcern::new(),
    })
}
pub(super) fn clone_read_concern(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<ReadConcernData, _>(|d| {
        native_extra(ReadConcernData {
            inner: d.inner.clone(),
        })
    })
}

pub(super) fn create_write_concern(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(WriteConcernData {
        inner: WriteConcern::new(),
    })
}
pub(super) fn clone_write_concern(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<WriteConcernData, _>(|d| {
        native_extra(WriteConcernData {
            inner: d.inner.clone(),
        })
    })
}

pub(super) fn create_server_api(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(ServerApiData { inner: None })
}
pub(super) fn clone_server_api(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<ServerApiData, _>(|d| {
        native_extra(ServerApiData {
            inner: d.inner.clone(),
        })
    })
}

/* ---------- Constructors from C Handles ---------- */

pub(super) fn make_read_preference(vm: &mut Vm, rp: ReadPrefs) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\Driver\\ReadPreference",
        ReadPreferenceData { inner: rp },
    )
}

pub(super) fn make_read_concern(vm: &mut Vm, rc: ReadConcern) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\Driver\\ReadConcern",
        ReadConcernData { inner: rc },
    )
}

pub(super) fn make_write_concern(vm: &mut Vm, wc: WriteConcern) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\Driver\\WriteConcern",
        WriteConcernData { inner: wc },
    )
}

/* ---------- Mode String Helpers ---------- */

pub(super) fn mode_from_str(s: &[u8]) -> Option<u32> {
    if s.eq_ignore_ascii_case(b"primary") {
        Some(MONGOC_READ_PRIMARY)
    } else if s.eq_ignore_ascii_case(b"primaryPreferred") {
        Some(MONGOC_READ_PRIMARY_PREFERRED)
    } else if s.eq_ignore_ascii_case(b"secondary") {
        Some(MONGOC_READ_SECONDARY)
    } else if s.eq_ignore_ascii_case(b"secondaryPreferred") {
        Some(MONGOC_READ_SECONDARY_PREFERRED)
    } else if s.eq_ignore_ascii_case(b"nearest") {
        Some(MONGOC_READ_NEAREST)
    } else {
        None
    }
}

pub(super) fn mode_to_str(mode: u32) -> &'static str {
    match mode {
        MONGOC_READ_PRIMARY => "primary",
        MONGOC_READ_PRIMARY_PREFERRED => "primaryPreferred",
        MONGOC_READ_SECONDARY => "secondary",
        MONGOC_READ_SECONDARY_PREFERRED => "secondaryPreferred",
        MONGOC_READ_NEAREST => "nearest",
        _ => "primary",
    }
}

/* ---------- Comparison Hook ---------- */

pub(super) fn compare_option_objects(a: &ZObj, b: &ZObj) -> Option<i32> {
    if let (Some(x), Some(y)) = (
        a.native::<ReadPreferenceData, _>(|d| {
            (
                d.inner.mode(),
                d.inner.max_staleness_seconds(),
                d.inner.tags().map(|t| t.as_bytes().to_vec()),
            )
        }),
        b.native::<ReadPreferenceData, _>(|d| {
            (
                d.inner.mode(),
                d.inner.max_staleness_seconds(),
                d.inner.tags().map(|t| t.as_bytes().to_vec()),
            )
        }),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<ReadConcernData, _>(|d| d.inner.level()),
        b.native::<ReadConcernData, _>(|d| d.inner.level()),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<WriteConcernData, _>(|d| {
            (
                d.inner.w(),
                d.inner.wtag(),
                d.inner.wtimeout(),
                d.inner.journal(),
            )
        }),
        b.native::<WriteConcernData, _>(|d| {
            (
                d.inner.w(),
                d.inner.wtag(),
                d.inner.wtimeout(),
                d.inner.journal(),
            )
        }),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<ServerApiData, _>(|d| {
            d.inner
                .as_ref()
                .map(|s| (s.version.clone(), s.strict, s.deprecation_errors))
        }),
        b.native::<ServerApiData, _>(|d| {
            d.inner
                .as_ref()
                .map(|s| (s.version.clone(), s.strict, s.deprecation_errors))
        }),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    None
}

/* ---------- ReadPreference Methods ---------- */

pub(super) fn rp_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mode_s = super::zstr_arg(vm, &arg(args, 0));
    let Some(mode) = mode_from_str(mode_s.as_bytes()) else {
        throw_invalid_arg(
            vm,
            format!(
                "Invalid mode: '{}'",
                String::from_utf8_lossy(mode_s.as_bytes())
            ),
        );
        return Zval::Null;
    };
    let mut rp = ReadPrefs::new(mode);
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let tags_val = arg(args, 1);
        match super::bson_codec::php_array_to_bson(vm, &tags_val) {
            Ok(tags_doc) => rp.set_tags(&tags_doc),
            Err(_) => return Zval::Null,
        }
    }
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        let Zval::Arr(opts) = arg(args, 2) else {
            throw_invalid_arg(vm, "Expected options to be an array");
            return Zval::Null;
        };
        let entries: Vec<(Key, Zval)> = opts
            .iter()
            .map(|(k, v)| ((*k).clone(), (*v).clone()))
            .collect();
        for (k, v) in entries {
            let Key::Str(ks) = k else { continue };
            match ks.as_bytes() {
                b"maxStalenessSeconds" => {
                    let secs = to_long(&v);
                    if secs != -1 && secs < 90 {
                        throw_invalid_arg(
                            vm,
                            format!("Expected maxStalenessSeconds to be >= 90, {secs} given"),
                        );
                        return Zval::Null;
                    }
                    rp.set_max_staleness_seconds(secs);
                }
                b"hedge" => match super::bson_codec::php_to_bson(vm, &v) {
                    Ok(hedge_doc) => rp.set_hedge(&hedge_doc),
                    Err(_) => return Zval::Null,
                },
                _ => {}
            }
        }
    }
    if !rp.is_valid() {
        throw_invalid_arg(vm, "Invalid ReadPreference options");
        return Zval::Null;
    }
    this.native::<ReadPreferenceData, _>(|d| {
        d.inner = rp;
    });
    Zval::Null
}

pub(super) fn rp_get_mode_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let m = vm
        .this_object()
        .and_then(|o| o.native::<ReadPreferenceData, _>(|d| d.inner.mode()))
        .unwrap_or(MONGOC_READ_PRIMARY);
    super::zstr_val(mode_to_str(m))
}

pub(super) fn rp_get_tag_sets(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let tags = vm.this_object().and_then(|o| {
        o.native::<ReadPreferenceData, _>(|d| d.inner.tags())
            .flatten()
    });
    match tags {
        Some(doc) => {
            // getTagSets() exposes each tag document as an associative array.
            let map = super::bson_codec::TypeMap {
                document: super::bson_codec::TargetType::Array,
                ..Default::default()
            };
            super::bson_codec::decode_array(vm, doc.as_bytes(), &map, "")
                .unwrap_or_else(|_| ZArray::new().into())
        }
        None => ZArray::new().into(),
    }
}

pub(super) fn rp_get_max_staleness(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let secs = vm
        .this_object()
        .and_then(|o| o.native::<ReadPreferenceData, _>(|d| d.inner.max_staleness_seconds()))
        .unwrap_or(-1);
    Zval::Long(secs)
}

pub(super) fn rp_get_hedge(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let hedge = vm.this_object().and_then(|o| {
        o.native::<ReadPreferenceData, _>(|d| d.inner.hedge())
            .flatten()
    });
    match hedge {
        Some(doc) if doc.as_bytes().len() > 5 => {
            super::bson_codec::bson_to_php(vm, doc.as_bytes(), None).unwrap_or(Zval::Null)
        }
        _ => Zval::Null,
    }
}

pub(super) fn rp_bson_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((mode, tags, max_stale, hedge)) = this.native::<ReadPreferenceData, _>(|d| {
        (
            d.inner.mode(),
            d.inner.tags(),
            d.inner.max_staleness_seconds(),
            d.inner.hedge(),
        )
    }) else {
        return Zval::Null;
    };
    let obj = vm.new_stdclass();
    let mut dyn_arr = ZArray::new();
    dyn_arr.set(
        Key::Str(b"mode".as_slice().into()),
        super::zstr_val(mode_to_str(mode)),
    );
    if let Some(t) = tags
        && t.as_bytes().len() > 5
        && let Ok(tv) = super::bson_codec::bson_array_to_php(vm, t.as_bytes(), None)
    {
        dyn_arr.set(Key::Str(b"tags".as_slice().into()), tv);
    }
    if max_stale != -1 {
        dyn_arr.set(
            Key::Str(b"maxStalenessSeconds".as_slice().into()),
            Zval::Long(max_stale),
        );
    }
    if let Some(h) = hedge
        && h.as_bytes().len() > 5
        && let Ok(hv) = super::bson_codec::bson_to_php(vm, h.as_bytes(), None)
    {
        dyn_arr.set(Key::Str(b"hedge".as_slice().into()), hv);
    }
    *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
    Zval::Obj(obj)
}

pub(super) fn rp_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return ZArray::new().into();
    };
    let Some((mode, tags, max_stale)) = this.native::<ReadPreferenceData, _>(|d| {
        (
            d.inner.mode(),
            d.inner.tags(),
            d.inner.max_staleness_seconds(),
        )
    }) else {
        return ZArray::new().into();
    };
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"mode".as_slice().into()),
        super::zstr_val(mode_to_str(mode)),
    );
    if let Some(t) = tags
        && t.as_bytes().len() > 5
        && let Ok(tv) = super::bson_codec::bson_array_to_php(vm, t.as_bytes(), None)
    {
        arr.set(Key::Str(b"tags".as_slice().into()), tv);
    }
    if max_stale != -1 {
        arr.set(
            Key::Str(b"maxStalenessSeconds".as_slice().into()),
            Zval::Long(max_stale),
        );
    }
    arr.into()
}

pub(super) fn rp_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rp_debug_info(vm, args)
}

pub(super) fn rp_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(ms)) = arr
            .get(&Key::Str(b"mode".as_slice().into()))
            .map(|v| (*v).clone())
        && let Some(mode) = mode_from_str(ms.as_bytes())
    {
        this.native::<ReadPreferenceData, _>(|d| {
            d.inner = ReadPrefs::new(mode);
        });
        return Zval::Null;
    }
    throw_invalid_arg(vm, "Could not unserialize MongoDB\\Driver\\ReadPreference");
    Zval::Null
}

/* ---------- ReadConcern Methods ---------- */

pub(super) fn rc_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut rc = ReadConcern::new();
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let s = super::zstr_arg(vm, &arg(args, 0));
        if s.is_empty() {
            throw_invalid_arg(vm, "ReadConcern level cannot be empty");
            return Zval::Null;
        }
        let Ok(cs) = cstr(s.as_bytes()) else {
            throw_invalid_arg(vm, "ReadConcern level cannot contain null bytes");
            return Zval::Null;
        };
        rc.set_level(&cs);
    }
    this.native::<ReadConcernData, _>(|d| {
        d.inner = rc;
    });
    Zval::Null
}

pub(super) fn rc_get_level(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match vm.this_object().and_then(|o| {
        o.native::<ReadConcernData, _>(|d| d.inner.level())
            .flatten()
    }) {
        Some(l) => super::zstr_val(l),
        None => Zval::Null,
    }
}

pub(super) fn rc_is_default(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<ReadConcernData, _>(|d| d.inner.is_default()))
        .unwrap_or(true);
    Zval::Bool(v)
}

pub(super) fn rc_bson_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let level = vm.this_object().and_then(|o| {
        o.native::<ReadConcernData, _>(|d| d.inner.level())
            .flatten()
    });
    let obj = vm.new_stdclass();
    if let Some(l) = level {
        let mut dyn_arr = ZArray::new();
        dyn_arr.set(Key::Str(b"level".as_slice().into()), super::zstr_val(l));
        *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
    }
    Zval::Obj(obj)
}

pub(super) fn rc_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some(l) = vm.this_object().and_then(|o| {
        o.native::<ReadConcernData, _>(|d| d.inner.level())
            .flatten()
    }) {
        arr.set(Key::Str(b"level".as_slice().into()), super::zstr_val(l));
    }
    arr.into()
}

pub(super) fn rc_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_debug_info(vm, args)
}

pub(super) fn rc_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut rc = ReadConcern::new();
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(l)) = arr
            .get(&Key::Str(b"level".as_slice().into()))
            .map(|v| (*v).clone())
        && let Ok(cs) = cstr(l.as_bytes())
    {
        rc.set_level(&cs);
    }
    this.native::<ReadConcernData, _>(|d| {
        d.inner = rc;
    });
    Zval::Null
}

/* ---------- WriteConcern Methods ---------- */

pub(super) fn wc_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut wc = WriteConcern::new();
    match arg(args, 0) {
        Zval::Long(w) => {
            if w < 0 || w > i64::from(i32::MAX) {
                throw_invalid_arg(
                    vm,
                    format!("Expected w to be >= 0 and <= {}, {w} given", i32::MAX),
                );
                return Zval::Null;
            }
            wc.set_w(w as i32);
        }
        Zval::Str(s) => {
            if s.as_bytes() == b"majority" {
                wc.set_w(MONGOC_WRITE_CONCERN_W_MAJORITY);
            } else {
                let Ok(cs) = cstr(s.as_bytes()) else {
                    throw_invalid_arg(vm, "WriteConcern tag cannot contain null bytes");
                    return Zval::Null;
                };
                wc.set_wtag(&cs);
            }
        }
        _ => {
            throw_invalid_arg(vm, "Expected w to be an int or string");
            return Zval::Null;
        }
    }
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let wt = to_long(&arg(args, 1));
        if wt < 0 {
            throw_invalid_arg(vm, format!("Expected wtimeout to be >= 0, {wt} given"));
            return Zval::Null;
        }
        wc.set_wtimeout(wt);
    }
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        let j = truthy(&arg(args, 2));
        wc.set_journal(j);
    }
    if !wc.is_valid() {
        throw_invalid_arg(vm, "Invalid WriteConcern options");
        return Zval::Null;
    }
    this.native::<WriteConcernData, _>(|d| {
        d.inner = wc;
    });
    Zval::Null
}

pub(super) fn wc_get_w(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((w, wtag)) = this.native::<WriteConcernData, _>(|d| (d.inner.w(), d.inner.wtag()))
    else {
        return Zval::Null;
    };
    match w {
        MONGOC_WRITE_CONCERN_W_DEFAULT => Zval::Null,
        MONGOC_WRITE_CONCERN_W_MAJORITY => super::zstr_val("majority"),
        MONGOC_WRITE_CONCERN_W_TAG => wtag.map(super::zstr_val).unwrap_or(Zval::Null),
        w if w >= MONGOC_WRITE_CONCERN_W_UNACKNOWLEDGED => Zval::Long(i64::from(w)),
        _ => Zval::Null,
    }
}

pub(super) fn wc_get_wtimeout(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let wt = vm
        .this_object()
        .and_then(|o| o.native::<WriteConcernData, _>(|d| d.inner.wtimeout()))
        .unwrap_or(0);
    Zval::Long(wt)
}

pub(super) fn wc_get_journal(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match vm.this_object().and_then(|o| {
        o.native::<WriteConcernData, _>(|d| d.inner.journal())
            .flatten()
    }) {
        Some(j) => Zval::Bool(j),
        None => Zval::Null,
    }
}

pub(super) fn wc_is_default(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<WriteConcernData, _>(|d| d.inner.is_default()))
        .unwrap_or(true);
    Zval::Bool(v)
}

pub(super) fn wc_bson_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = wc_get_w(vm, args);
    let wt = wc_get_wtimeout(vm, args);
    let j = wc_get_journal(vm, args);
    let obj = vm.new_stdclass();
    let mut dyn_arr = ZArray::new();
    if !matches!(w, Zval::Null) {
        dyn_arr.set(Key::Str(b"w".as_slice().into()), w);
    }
    if let Zval::Long(ms) = wt
        && ms > 0
    {
        dyn_arr.set(Key::Str(b"wtimeout".as_slice().into()), Zval::Long(ms));
    }
    if let Zval::Bool(jb) = j {
        dyn_arr.set(Key::Str(b"j".as_slice().into()), Zval::Bool(jb));
    }
    *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
    Zval::Obj(obj)
}

pub(super) fn wc_debug_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = wc_get_w(vm, args);
    let wt = wc_get_wtimeout(vm, args);
    let j = wc_get_journal(vm, args);
    let mut arr = ZArray::new();
    if !matches!(w, Zval::Null) {
        arr.set(Key::Str(b"w".as_slice().into()), w);
    }
    if let Zval::Bool(jb) = j {
        arr.set(Key::Str(b"j".as_slice().into()), Zval::Bool(jb));
    }
    if let Zval::Long(ms) = wt
        && ms > 0
    {
        arr.set(Key::Str(b"wtimeout".as_slice().into()), Zval::Long(ms));
    }
    arr.into()
}

pub(super) fn wc_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    wc_debug_info(vm, args)
}

pub(super) fn wc_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let mut wc = WriteConcern::new();
    if let Zval::Arr(arr) = arg(args, 0) {
        if let Some(wv) = arr
            .get(&Key::Str(b"w".as_slice().into()))
            .map(|v| (*v).clone())
        {
            match &wv {
                Zval::Long(i) => wc.set_w(*i as i32),
                Zval::Str(s) if s.as_bytes() == b"majority" => {
                    wc.set_w(MONGOC_WRITE_CONCERN_W_MAJORITY);
                }
                Zval::Str(s) => {
                    if let Ok(cs) = cstr(s.as_bytes()) {
                        wc.set_wtag(&cs);
                    }
                }
                _ => {}
            }
        }
        if let Some(Zval::Long(ms)) = arr
            .get(&Key::Str(b"wtimeout".as_slice().into()))
            .map(|v| (*v).clone())
        {
            wc.set_wtimeout(ms);
        }
        if let Some(Zval::Bool(j)) = arr
            .get(&Key::Str(b"j".as_slice().into()))
            .map(|v| (*v).clone())
        {
            wc.set_journal(j);
        }
    }
    this.native::<WriteConcernData, _>(|d| {
        d.inner = wc;
    });
    Zval::Null
}

/* ---------- ServerApi Methods ---------- */

pub(super) fn server_api_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let ver = super::zstr_arg(vm, &arg(args, 0));
    let strict = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        Some(truthy(&arg(args, 1)))
    } else {
        None
    };
    let dep = if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        Some(truthy(&arg(args, 2)))
    } else {
        None
    };
    let ver_str = String::from_utf8_lossy(ver.as_bytes());
    match ServerApi::new(&ver_str, strict, dep) {
        Ok(api) => {
            this.native::<ServerApiData, _>(|d| {
                d.inner = Some(api);
            });
        }
        Err(e) => {
            throw_invalid_arg(vm, e.message_str());
        }
    }
    Zval::Null
}

pub(super) fn server_api_bson_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let obj = vm.new_stdclass();
    if let Some(Some((ver, strict, dep))) = this.native::<ServerApiData, _>(|d| {
        d.inner
            .as_ref()
            .map(|api| (api.version.clone(), api.strict, api.deprecation_errors))
    }) {
        let mut dyn_arr = ZArray::new();
        dyn_arr.set(
            Key::Str(b"version".as_slice().into()),
            super::zstr_val(ver.as_str()),
        );
        if let Some(s) = strict {
            dyn_arr.set(Key::Str(b"strict".as_slice().into()), Zval::Bool(s));
        }
        if let Some(de) = dep {
            dyn_arr.set(
                Key::Str(b"deprecationErrors".as_slice().into()),
                Zval::Bool(de),
            );
        }
        *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
    }
    Zval::Obj(obj)
}

pub(super) fn server_api_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    if let Some(this) = vm.this_object()
        && let Some(Some((ver, strict, dep))) = this.native::<ServerApiData, _>(|d| {
            d.inner
                .as_ref()
                .map(|api| (api.version.clone(), api.strict, api.deprecation_errors))
        })
    {
        arr.set(
            Key::Str(b"version".as_slice().into()),
            super::zstr_val(ver.as_str()),
        );
        if let Some(s) = strict {
            arr.set(Key::Str(b"strict".as_slice().into()), Zval::Bool(s));
        }
        if let Some(de) = dep {
            arr.set(
                Key::Str(b"deprecationErrors".as_slice().into()),
                Zval::Bool(de),
            );
        }
    }
    arr.into()
}

pub(super) fn server_api_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    server_api_debug_info(vm, args)
}

pub(super) fn server_api_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(v)) = arr
            .get(&Key::Str(b"version".as_slice().into()))
            .map(|v| (*v).clone())
    {
        let strict = arr
            .get(&Key::Str(b"strict".as_slice().into()))
            .and_then(|x| match &*x {
                Zval::Bool(b) => Some(*b),
                _ => None,
            });
        let dep = arr
            .get(&Key::Str(b"deprecationErrors".as_slice().into()))
            .and_then(|x| match &*x {
                Zval::Bool(b) => Some(*b),
                _ => None,
            });
        let vs = String::from_utf8_lossy(v.as_bytes());
        if let Ok(api) = ServerApi::new(&vs, strict, dep) {
            this.native::<ServerApiData, _>(|d| {
                d.inner = Some(api);
            });
            return Zval::Null;
        }
    }
    throw_invalid_arg(vm, "Could not unserialize MongoDB\\Driver\\ServerApi");
    Zval::Null
}
