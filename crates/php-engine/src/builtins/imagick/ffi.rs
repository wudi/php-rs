//! MagickWand FFI. All `unsafe` Imagick calls stay in this module and the
//! generated declarations.

#![allow(unsafe_code, dead_code, non_snake_case)]

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_ulong, c_void};
use std::sync::Once;

include!("generated_ffi.rs");

static INIT: Once = Once::new();

pub(super) fn ensure_init() {
    INIT.call_once(|| unsafe {
        phprs_imagick_genesis();
    });
}

pub(super) fn cstr(bytes: &[u8]) -> Option<CString> {
    CString::new(bytes).ok()
}

pub(super) fn magick_error(wand: *mut MagickWand) -> (i32, String) {
    let mut buf = [0 as c_char; 4096];
    let severity = unsafe { phprs_magick_exception(wand, buf.as_mut_ptr(), buf.len() as _) };
    let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (severity, msg)
}

pub(super) fn draw_error(wand: *mut DrawingWand) -> (i32, String) {
    let mut buf = [0 as c_char; 4096];
    let severity = unsafe { phprs_draw_exception(wand, buf.as_mut_ptr(), buf.len() as _) };
    let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (severity, msg)
}

pub(super) fn pixel_error(wand: *mut PixelWand) -> (i32, String) {
    let mut buf = [0 as c_char; 4096];
    let severity = unsafe { phprs_pixel_exception(wand, buf.as_mut_ptr(), buf.len() as _) };
    let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (severity, msg)
}

pub(super) fn iterator_error(wand: *mut PixelIterator) -> (i32, String) {
    let mut buf = [0 as c_char; 4096];
    let severity =
        unsafe { phprs_pixel_iterator_exception(wand, buf.as_mut_ptr(), buf.len() as _) };
    let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (severity, msg)
}

pub(super) fn take_c_string(ptr: *mut c_char) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes().to_vec();
    unsafe {
        MagickRelinquishMemory(ptr as *mut c_void);
    }
    Some(bytes)
}

pub(super) fn take_blob(ptr: *mut u8, len: usize) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    unsafe {
        MagickRelinquishMemory(ptr as *mut c_void);
    }
    Some(bytes)
}

pub(super) fn version_string() -> String {
    ensure_init();
    let mut n = 0u64;
    let ptr = unsafe { phprs_imagick_magick_version(&mut n) };
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn copyright() -> String {
    ensure_init();
    let ptr = unsafe { phprs_imagick_copyright() };
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) fn release_date() -> String {
    ensure_init();
    let ptr = unsafe { phprs_imagick_release_date() };
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) fn quantum_range_long() -> i64 {
    ensure_init();
    let ptr = unsafe { phprs_imagick_quantum_range() };
    if ptr.is_null() {
        65535
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .parse()
            .unwrap_or(65535)
    }
}

pub(super) fn hdri_enabled() -> bool {
    unsafe { phprs_imagick_hdri() != 0 }
}

pub(super) fn quantum_depth() -> i32 {
    unsafe { phprs_imagick_quantum_depth() }
}

pub(super) fn lib_version() -> u64 {
    unsafe { phprs_imagick_lib_version() as u64 }
}

// Kernel helpers from the C shim.
unsafe extern "C" {
    pub fn phprs_acquire_kernel(spec: *const c_char) -> *mut KernelInfo;
    pub fn phprs_kernel_from_builtin(kernel: i64, shape: *const c_char) -> *mut KernelInfo;
    pub fn phprs_kernel_from_values(
        values: *const f64,
        width: usize,
        height: usize,
        origin_x: usize,
        origin_y: usize,
    ) -> *mut KernelInfo;
    pub fn phprs_destroy_kernel(k: *mut KernelInfo) -> *mut KernelInfo;
    pub fn phprs_scale_kernel(k: *mut KernelInfo, scale: f64, flags: c_int);
    pub fn phprs_unity_add_kernel(k: *mut KernelInfo, scale: f64);
    pub fn phprs_clone_kernel(k: *const KernelInfo) -> *mut KernelInfo;
    pub fn phprs_kernel_next(k: *const KernelInfo) -> *mut KernelInfo;
    pub fn phprs_clone_kernel_single(k: *const KernelInfo) -> *mut KernelInfo;
    pub fn phprs_kernel_width(k: *const KernelInfo) -> u64;
    pub fn phprs_kernel_height(k: *const KernelInfo) -> u64;
    pub fn phprs_kernel_value(k: *const KernelInfo, i: u64) -> f64;
    pub fn phprs_to_mime(format: *const c_char) -> *mut c_char;
    pub fn phprs_identify_format(wand: *mut MagickWand, fmt: *const c_char) -> *mut c_char;
    pub fn phprs_image_histogram(wand: *mut MagickWand, n: *mut usize) -> *mut *mut PixelWand;
    pub fn phprs_current_iterator_row(it: *mut PixelIterator, n: *mut usize)
    -> *mut *mut PixelWand;
    pub fn phprs_next_iterator_row(it: *mut PixelIterator, n: *mut usize) -> *mut *mut PixelWand;
    pub fn phprs_previous_iterator_row(
        it: *mut PixelIterator,
        n: *mut usize,
    ) -> *mut *mut PixelWand;
    pub fn phprs_set_registry(key: *const c_char, value: *const c_char) -> c_int;
    pub fn phprs_get_registry(key: *const c_char) -> *mut c_char;
    pub fn phprs_list_registry(n: *mut usize) -> *mut *mut c_char;
    pub fn phprs_free_registry_list(list: *mut *mut c_char, n: usize);
    pub fn phprs_destroy_pixel_wands(wands: *mut *mut PixelWand, n: usize);
    pub fn phprs_query_formats(pattern: *const c_char, n: *mut usize) -> *mut *mut c_char;
    pub fn phprs_query_fonts(pattern: *const c_char, n: *mut usize) -> *mut *mut c_char;
    pub fn phprs_image_profiles(
        wand: *mut MagickWand,
        pattern: *const c_char,
        n: *mut usize,
    ) -> *mut *mut c_char;
    pub fn phprs_image_properties(
        wand: *mut MagickWand,
        pattern: *const c_char,
        n: *mut usize,
    ) -> *mut *mut c_char;
    pub fn phprs_image_artifacts(
        wand: *mut MagickWand,
        pattern: *const c_char,
        n: *mut usize,
    ) -> *mut *mut c_char;
    pub fn phprs_wand_options(
        wand: *mut MagickWand,
        pattern: *const c_char,
        n: *mut usize,
    ) -> *mut *mut c_char;
    pub fn MagickCompareImageChannels(
        wand: *mut MagickWand,
        reference: *mut MagickWand,
        channel: c_int,
        metric: c_int,
        distortion: *mut c_double,
    ) -> *mut MagickWand;
    pub fn phprs_draw_affine(
        wand: *mut DrawingWand,
        sx: c_double,
        rx: c_double,
        ry: c_double,
        sy: c_double,
        tx: c_double,
        ty: c_double,
    );
    pub fn phprs_draw_set_resolution(
        wand: *mut *mut DrawingWand,
        x: c_double,
        y: c_double,
    ) -> c_int;
    pub fn phprs_kernel_append(kernel: *mut KernelInfo, add: *const KernelInfo);
    pub fn phprs_PixelGetRedQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetGreenQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetBlueQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetBlackQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetCyanQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetMagentaQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetYellowQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetAlphaQuantum(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelGetIndex(wand: *const PixelWand) -> c_double;
    pub fn phprs_PixelSetRedQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetGreenQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetBlueQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetBlackQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetCyanQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetMagentaQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetYellowQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetAlphaQuantum(wand: *mut PixelWand, value: c_double);
    pub fn phprs_PixelSetIndex(wand: *mut PixelWand, value: c_double);
    pub fn phprs_quantum_range() -> c_ulong;
    pub fn phprs_MagickGetAntialias(wand: *const MagickWand) -> c_int;
    pub fn phprs_MagickSetImageVirtualPixelMethod(wand: *mut MagickWand, method: c_int) -> c_int;
    pub fn phprs_pixel_iterator_valid(it: *mut PixelIterator) -> c_int;
    pub fn phprs_query_configure_options(pattern: *const c_char, n: *mut usize)
    -> *mut *mut c_char;
    pub fn phprs_query_configure_option(option: *const c_char) -> *mut c_char;
    pub fn phprs_similarity_image(
        wand: *mut MagickWand,
        reference: *const MagickWand,
        metric: c_int,
        threshold: c_double,
        x: *mut isize,
        y: *mut isize,
        width: *mut usize,
        height: *mut usize,
        similarity: *mut c_double,
    ) -> *mut MagickWand;
    pub fn phprs_MagickAnimateImages(wand: *mut MagickWand, server: *const c_char) -> c_int;
    pub fn phprs_set_progress_monitor(
        wand: *mut MagickWand,
        cb: Option<unsafe extern "C" fn(*const c_char, i64, u64, *mut c_void) -> c_int>,
    ) -> c_int;
    pub fn phprs_export_pixels(
        wand: *mut MagickWand,
        x: isize,
        y: isize,
        columns: usize,
        rows: usize,
        map: *const c_char,
        storage: c_int,
        pixels: *mut c_void,
    ) -> c_int;
    pub fn phprs_import_pixels(
        wand: *mut MagickWand,
        x: isize,
        y: isize,
        columns: usize,
        rows: usize,
        map: *const c_char,
        storage: c_int,
        pixels: *const c_void,
    ) -> c_int;
    pub fn phprs_image_statistic(
        wand: *mut MagickWand,
        index: c_ulong,
        mean: *mut c_double,
        minima: *mut c_double,
        maxima: *mut c_double,
        standard_deviation: *mut c_double,
        depth: *mut c_ulong,
    ) -> c_int;
}
