//! Progress monitors and sub-image matching.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};

use super::ffi::{self};
use super::methods::throw_imagick;
use super::wand::{self, ImagickData};
use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::builtins::arg;
use crate::builtins::ext_kit::{self, float_arg, has_arg, int_arg, assign_ref_arg, str_arg};
use crate::vm::Vm;
use crate::zval::Zval;

thread_local! {
    static PROGRESS_VM: Cell<usize> = const { Cell::new(0) };
    static PROGRESS_CB: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn bind_progress_vm(vm: &mut Vm) {
    PROGRESS_VM.with(|slot| slot.set(std::ptr::from_mut(vm) as usize));
}

unsafe extern "C" fn progress_trampoline(
    _text: *const c_char,
    offset: i64,
    span: u64,
    _user: *mut c_void,
) -> i32 {
    let vm = PROGRESS_VM.with(|slot| slot.get()) as *mut Vm;
    let cb = PROGRESS_CB.with(|slot| slot.get()) as *const Zval;
    if vm.is_null() || cb.is_null() {
        return 1;
    }
    let vm = unsafe { &mut *vm };
    let cb = unsafe { &*cb };
    match vm.call_value(cb, vec![Zval::Long(offset), Zval::Long(span as i64)]) {
        Some(Zval::Bool(false)) => 0,
        Some(_) => 1,
        None => 0,
    }
}

pub(super) fn set_progress_monitor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    bind_progress_vm(vm);
    let cb = arg(args, 0);
    if !vm.is_callable(&cb, None) {
        return throw_imagick(
            vm,
            "First argument to setProgressMonitor is expected to be a valid callback",
            1,
        );
    }
    if let Some(this) = vm.this() {
        this.native::<ImagickData, _>(|d| d.progress = Some(cb.clone()));
        if let Some(stored) = this.native::<ImagickData, _>(|d| {
            d.progress
                .as_ref()
                .map(|v| v as *const Zval)
                .unwrap_or(std::ptr::null())
        }) {
            PROGRESS_CB.with(|slot| slot.set(stored as usize));
        }
    }
    let ok = unsafe { ffi::phprs_set_progress_monitor(wand, Some(progress_trampoline)) };
    Zval::Bool(ok != 0)
}

pub(super) fn set_image_progress_monitor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let enabled = ext_kit::ini_str(vm, "imagick.progress_monitor")
        .is_some_and(|v| ext_kit::parse_ini_bool(v.as_bytes()));
    if !enabled {
        return throw_imagick(vm, "Progress monitoring is disabled in ini-settings", 1);
    }
    let filename = str_arg(args, 0);
    if let Err(e) = super::methods::check_draw_font_path(vm, filename.as_bytes()) {
        return e;
    }
    if let Some(this) = vm.this() {
        this.native::<ImagickData, _>(|d| d.progress_file = Some(filename.as_bytes().to_vec()));
    }
    bind_progress_vm(vm);
    let ok = unsafe { ffi::phprs_set_progress_monitor(wand, Some(file_progress_trampoline)) };
    Zval::Bool(ok != 0)
}

unsafe extern "C" fn file_progress_trampoline(
    text: *const c_char,
    offset: i64,
    span: u64,
    _user: *mut c_void,
) -> i32 {
    let vm = PROGRESS_VM.with(|slot| slot.get()) as *mut Vm;
    if vm.is_null() {
        return 0;
    }
    let vm = unsafe { &mut *vm };
    let Some(this) = vm.this() else {
        return 0;
    };
    let Some(path) = this.native::<ImagickData, _>(|d| d.progress_file.clone()) else {
        return 0;
    };
    let Some(path) = path else {
        return 0;
    };
    let text = if text.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    };
    let line = format!("text: {text}, offset: {offset}, span: {span}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(String::from_utf8_lossy(&path).as_ref())
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    1
}

pub(super) fn subimage_match(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(reference) = arg(args, 0) else {
        return throw_imagick(vm, "Imagick object expected", 1);
    };
    let Some(ref_wand) = wand::wand_of_obj(&reference) else {
        return throw_imagick(vm, "Imagick object expected", 1);
    };
    let threshold = if has_arg(args, 3) {
        float_arg(args, 3, 0.0)
    } else {
        0.0
    };
    let metric = if has_arg(args, 4) {
        int_arg(args, 4, 10) as i32
    } else {
        10
    };
    let mut x = 0isize;
    let mut y = 0isize;
    let mut width = 0usize;
    let mut height = 0usize;
    let mut similarity = 0.0;
    let out = unsafe {
        ffi::phprs_similarity_image(
            wand,
            ref_wand,
            metric,
            threshold,
            &mut x,
            &mut y,
            &mut width,
            &mut height,
            &mut similarity,
        )
    };
    if out.is_null() {
        return super::methods::wand_fail(vm, wand, "subimagematch failed");
    }
    if has_arg(args, 2) {
        assign_ref_arg(vm, args, 2, Zval::Double(similarity));
    }
    if has_arg(args, 1) {
        let mut best = ZArray::new();
        ext_kit::put(&mut best, "x", Zval::Long(x as i64));
        ext_kit::put(&mut best, "y", Zval::Long(y as i64));
        ext_kit::put(&mut best, "width", Zval::Long(width as i64));
        ext_kit::put(&mut best, "height", Zval::Long(height as i64));
        assign_ref_arg(vm, args, 1, Zval::arr(best));
    }
    wand::new_imagick(vm, out)
}
