//! Imagick virtual properties: `$image->width`, `$image->height`, `$image->format`.
//!
//! PECL Imagick overrides `read_property` only. `isset` / `empty` therefore
//! follow the standard handler and report virtual properties as unset.

use super::ffi;
use super::wand::ImagickData;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub(super) fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, _is: bool) -> Option<Zval> {
    let n = name.as_bytes();
    let stored = o.ce().props.keys().any(|key| key.as_bytes() == n)
        || o.dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|props| props.get_str(n).is_some());
    // PECL asks the standard handler first so subclass declared properties,
    // dynamic properties, and __isset / __get keep their usual precedence.
    if stored || vm.isset_property_scoped(o, name, None, false) {
        return None;
    }
    let wand = o.native::<ImagickData, _>(|d| d.wand)?;
    if wand.is_null() || unsafe { ffi::MagickGetNumberImages(wand) } == 0 {
        return Some(Zval::Null);
    }
    match n {
        b"width" => Some(Zval::Long(unsafe { ffi::MagickGetImageWidth(wand) } as i64)),
        b"height" => Some(Zval::Long(unsafe { ffi::MagickGetImageHeight(wand) } as i64)),
        b"format" => {
            let ptr = unsafe { ffi::MagickGetImageFormat(wand) };
            let mut bytes = ffi::take_c_string(ptr).unwrap_or_default();
            bytes.make_ascii_lowercase();
            Some(Zval::str(ZStr::from_slice(&bytes)))
        }
        _ => Some(Zval::Null),
    }
}
