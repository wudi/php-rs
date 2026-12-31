//! Hand-written Imagick, ImagickDraw, ImagickPixel, ImagickPixelIterator and
//! ImagickKernel methods that do not map onto a single MagickWand call.
#![allow(non_snake_case, dead_code)]

use std::ffi::CString;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::ext_kit::{self, array_arg, bool_arg, float_arg, has_arg, int_arg, str_arg};
use crate::builtins::{arg, fs};
use crate::object::ZObj;
use crate::resource;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::ffi::{self, MagickWand, PixelWand};
use super::wand::{self, ImagickData};

const VIRTUAL: &[&[u8]] = &[
    b"CANVAS",
    b"CAPTION",
    b"CLIPBOARD",
    b"FRACTAL",
    b"GRADIENT",
    b"GRANITE",
    b"HALD",
    b"INLINE",
    b"LABEL",
    b"LOGO",
    b"MAGICK",
    b"MAP",
    b"MASK",
    b"MATTE",
    b"NETSCAPE",
    b"NULL",
    b"PANGO",
    b"PLASMA",
    b"PRINT",
    b"RADIAL-GRADIENT",
    b"RADIAL_GRADIENT",
    b"ROSE",
    b"SCAN",
    b"SCANX",
    b"TILE",
    b"UNIQUE",
    b"WIN",
    b"X",
    b"XC",
];

pub(super) fn throw_class(vm: &mut Vm, class: &str, msg: &str, code: i64) -> Zval {
    let _ = vm.find_class(class.as_bytes());
    let obj = vm.new_exception(class.as_bytes(), msg.as_bytes(), code);
    vm.throw(obj);
    Zval::Null
}

pub(super) fn throw_imagick(vm: &mut Vm, msg: &str, code: i64) -> Zval {
    throw_class(vm, "ImagickException", msg, code)
}

pub(super) fn unimplemented(vm: &mut Vm, class: &str, method: &str) -> Zval {
    throw_imagick(
        vm,
        &format!("{class}::{method} is not implemented in this php-rs build"),
        1,
    )
}

pub(super) fn wand_fail(vm: &mut Vm, wand: *mut MagickWand, fallback: &str) -> Zval {
    let (severity, msg) = ffi::magick_error(wand);
    if msg.is_empty() {
        throw_imagick(vm, fallback, 1)
    } else {
        throw_imagick(vm, &msg, severity as i64)
    }
}

fn draw_fail(vm: &mut Vm, wand: *mut ffi::DrawingWand, fallback: &str) -> Zval {
    let (severity, msg) = ffi::draw_error(wand);
    if msg.is_empty() {
        throw_class(vm, "ImagickException", fallback, 2)
    } else {
        throw_imagick(vm, &msg, severity as i64)
    }
}

pub(super) fn bool_status_imagick(
    vm: &mut Vm,
    wand: *mut MagickWand,
    status: i32,
    fallback: &str,
) -> Zval {
    if status == 0 {
        wand_fail(vm, wand, fallback)
    } else {
        Zval::Bool(true)
    }
}
pub(super) fn bool_status_draw(
    vm: &mut Vm,
    wand: *mut ffi::DrawingWand,
    status: i32,
    fallback: &str,
) -> Zval {
    if status == 0 {
        draw_fail(vm, wand, fallback)
    } else {
        Zval::Bool(true)
    }
}
pub(super) fn bool_status_pixel(
    vm: &mut Vm,
    wand: *mut PixelWand,
    status: i32,
    fallback: &str,
) -> Zval {
    if status == 0 {
        let (severity, msg) = ffi::pixel_error(wand);
        if msg.is_empty() {
            throw_class(vm, "ImagickException", fallback, 4)
        } else {
            throw_imagick(vm, &msg, severity as i64)
        }
    } else {
        Zval::Bool(true)
    }
}
pub(super) fn bool_status_iterator(
    vm: &mut Vm,
    wand: *mut ffi::PixelIterator,
    status: i32,
    fallback: &str,
) -> Zval {
    if status == 0 {
        let (severity, msg) = ffi::iterator_error(wand);
        if msg.is_empty() {
            throw_class(vm, "ImagickException", fallback, 3)
        } else {
            throw_imagick(vm, &msg, severity as i64)
        }
    } else {
        Zval::Bool(true)
    }
}

pub(super) fn owned_magick_string(vm: &mut Vm, ptr: *mut std::ffi::c_char) -> Zval {
    match ffi::take_c_string(ptr) {
        Some(bytes) => Zval::str(ZStr::from_slice(&bytes)),
        None => throw_imagick(vm, "Unable to read MagickWand string", 1),
    }
}

pub(super) fn optional_magick_string(ptr: *mut std::ffi::c_char) -> Zval {
    match ffi::take_c_string(ptr) {
        Some(bytes) if !bytes.is_empty() => Zval::str(ZStr::from_slice(&bytes)),
        _ => Zval::Null,
    }
}

fn c_path(bytes: &[u8]) -> Option<CString> {
    CString::new(bytes).ok()
}

fn is_virtual(path: &[u8]) -> bool {
    let Some(colon) = path.iter().position(|&b| b == b':') else {
        return false;
    };
    let head = &path[..colon];
    VIRTUAL.iter().any(|v| head.eq_ignore_ascii_case(v))
}

fn is_url(path: &[u8]) -> bool {
    path.windows(3).any(|w| w == b"://")
}

fn coder_name(path: &[u8]) -> Option<&[u8]> {
    let colon = path.iter().position(|&b| b == b':')?;
    Some(&path[..colon])
}

fn blocked_coder(path: &[u8]) -> bool {
    let Some(coder) = coder_name(path) else {
        return path.first() == Some(&b'@');
    };
    matches!(
        coder.to_ascii_uppercase().as_slice(),
        b"MSL" | b"MVG" | b"EPHEMERAL" | b"URL" | b"HTTPS" | b"HTTP" | b"FTP" | b"FTPS"
    )
}

fn at_file_path(path: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = path.strip_prefix(b"@") {
        return Some(rest);
    }
    let colon = path.iter().position(|&b| b == b':')?;
    path[colon + 1..].strip_prefix(b"@")
}

fn format_path(path: &[u8]) -> Option<&[u8]> {
    let colon = path.iter().position(|&b| b == b':')?;
    let rest = &path[colon + 1..];
    if rest.is_empty() || rest.starts_with(b"@") || is_virtual(path) {
        None
    } else if rest.contains(&b'/') || rest.contains(&b'\\') || rest.contains(&b'.') {
        Some(rest)
    } else {
        None
    }
}

pub(super) fn check_draw_font_path(vm: &mut Vm, path: &[u8]) -> Result<(), Zval> {
    check_read_path(vm, path).map(|_| ())
}

fn check_read_path(vm: &mut Vm, path: &[u8]) -> Result<Vec<u8>, Zval> {
    if path.is_empty() || path.len() >= 4096 {
        return Err(throw_imagick(vm, "Invalid filename provided", 1));
    }
    if blocked_coder(path) {
        return Err(throw_imagick(vm, "Unable to read image from filename", 1));
    }
    if let Some(file) = at_file_path(path) {
        check_read_path(vm, file)?;
        return Ok(path.to_vec());
    }
    if let Some(file) = format_path(path) {
        check_read_path(vm, file)?;
        return Ok(path.to_vec());
    }
    if is_virtual(path) {
        return Ok(path.to_vec());
    }
    if is_url(path) {
        if vm.sandbox.is_some() {
            let host = crate::sandbox::extract_url_host(path);
            if !crate::sandbox::check_net(vm, &host) {
                return Err(Zval::Null);
            }
        }
        return Ok(path.to_vec());
    }
    let abs = fs::expand_filepath(vm, path, None).unwrap_or_else(|| fs::abs_path(vm, path));
    if fs::check_open_basedir_ex(vm, &abs, false) {
        let shown = String::from_utf8_lossy(&abs);
        return Err(throw_imagick(
            vm,
            &format!(
                "open_basedir restriction in effect. File({shown}) is not within the allowed path(s)"
            ),
            1,
        ));
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &abs, false) {
        return Err(Zval::Null);
    }
    Ok(path.to_vec())
}

fn check_write_path(vm: &mut Vm, path: &[u8]) -> Result<(), Zval> {
    if path.is_empty() {
        return Err(throw_imagick(
            vm,
            "Can not use empty string as a filename",
            1,
        ));
    }
    if blocked_coder(path) {
        return Err(throw_imagick(vm, "Unable to write image", 1));
    }
    if let Some(file) = at_file_path(path).or_else(|| format_path(path)) {
        return check_write_path(vm, file);
    }
    if is_virtual(path) || is_url(path) {
        if is_url(path) && vm.sandbox.is_some() {
            let host = crate::sandbox::extract_url_host(path);
            if !crate::sandbox::check_net(vm, &host) {
                return Err(Zval::Null);
            }
        }
        return Ok(());
    }
    let abs = fs::expand_filepath(vm, path, None).unwrap_or_else(|| fs::abs_path(vm, path));
    if fs::check_open_basedir_ex(vm, &abs, false) {
        let shown = String::from_utf8_lossy(&abs);
        return Err(throw_imagick(
            vm,
            &format!(
                "open_basedir restriction in effect. File({shown}) is not within the allowed path(s)"
            ),
            1,
        ));
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &abs, true) {
        return Err(Zval::Null);
    }
    Ok(())
}

fn read_into(vm: &mut Vm, wand: *mut MagickWand, path: &[u8], ping: bool) -> Zval {
    let path = match check_read_path(vm, path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let Some(c) = c_path(&path) else {
        return throw_imagick(vm, "Invalid filename provided", 1);
    };
    let status = unsafe {
        if ping {
            ffi::MagickPingImage(wand, c.as_ptr())
        } else {
            ffi::MagickReadImage(wand, c.as_ptr())
        }
    };
    if status == 0 {
        return wand_fail(vm, wand, "Failed to read the file");
    }
    let filename = if is_virtual(&path) || is_url(&path) {
        CString::new("").unwrap()
    } else {
        c_path(&path).unwrap_or_else(|| CString::new("").unwrap())
    };
    unsafe {
        ffi::MagickSetImageFilename(wand, filename.as_ptr());
        ffi::MagickSetLastIterator(wand);
    }
    Zval::Bool(true)
}

fn read_blob(vm: &mut Vm, wand: *mut MagickWand, blob: &[u8], ping: bool) -> Zval {
    if blob.is_empty() {
        return throw_imagick(vm, "Empty image blob", 1);
    }
    let status = unsafe {
        if ping {
            ffi::MagickPingImageBlob(wand, blob.as_ptr() as _, blob.len())
        } else {
            ffi::MagickReadImageBlob(wand, blob.as_ptr() as _, blob.len())
        }
    };
    bool_status_imagick(vm, wand, status, "Unable to read image blob")
}

fn stream_bytes(vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
    let mut stream = resource::stream_of(vm, value)?;
    let mut out = Vec::new();
    loop {
        let chunk = stream.read_some(8192, vm)?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
        if out.len() > 256 * 1024 * 1024 {
            break;
        }
    }
    Some(out)
}

fn this_imagick(vm: &Vm) -> Option<ZObj> {
    vm.this()
}

fn set_out_of_bound(vm: &Vm, value: bool) {
    if let Some(this) = vm.this() {
        this.native::<ImagickData, _>(|d| d.next_out_of_bound = value);
    }
}

fn im_round(value: f64) -> i64 {
    if value >= 0.0 {
        (value + 0.5).floor() as i64
    } else {
        (value - 0.5).ceil() as i64
    }
}

fn thumbnail_dimensions(
    wand: *mut MagickWand,
    bestfit: bool,
    mut width: i64,
    mut height: i64,
    legacy: bool,
) -> Option<(usize, usize)> {
    let orig_w = unsafe { ffi::MagickGetImageWidth(wand) } as i64;
    let orig_h = unsafe { ffi::MagickGetImageHeight(wand) } as i64;
    if orig_w <= 0 || orig_h <= 0 {
        return None;
    }
    if width == orig_w && height == orig_h {
        return Some((width as usize, height as usize));
    }
    if bestfit {
        if width <= 0 || height <= 0 {
            return None;
        }
        let rx = width as f64 / orig_w as f64;
        let ry = height as f64 / orig_h as f64;
        if rx == ry {
            // keep requested
        } else if rx < ry {
            height = if legacy {
                (rx * orig_h as f64) as i64
            } else {
                im_round(rx * orig_h as f64)
            };
        } else {
            width = if legacy {
                (ry * orig_w as f64) as i64
            } else {
                im_round(ry * orig_w as f64)
            };
        }
        width = width.max(1);
        height = height.max(1);
    } else if width <= 0 && height <= 0 {
        return None;
    } else if width <= 0 || height <= 0 {
        if width <= 0 {
            let ratio = orig_h as f64 / height as f64;
            width = if legacy {
                (orig_w as f64 / ratio) as i64
            } else {
                im_round(orig_w as f64 / ratio)
            };
        } else {
            let ratio = orig_w as f64 / width as f64;
            height = if legacy {
                (orig_h as f64 / ratio) as i64
            } else {
                im_round(orig_h as f64 / ratio)
            };
        }
        width = width.max(1);
        height = height.max(1);
    }
    Some((width as usize, height as usize))
}

struct PixelTmp {
    wand: *mut PixelWand,
    owned: bool,
}

impl Drop for PixelTmp {
    fn drop(&mut self) {
        if self.owned && !self.wand.is_null() {
            unsafe {
                ffi::DestroyPixelWand(self.wand);
            }
        }
    }
}

fn pixel_from_zval(vm: &mut Vm, value: &Zval) -> Option<PixelTmp> {
    match value {
        Zval::Obj(o)
            if o.class_name()
                .as_bytes()
                .eq_ignore_ascii_case(b"ImagickPixel") =>
        {
            let wand = wand::pixel_of_obj(o)?;
            Some(PixelTmp { wand, owned: false })
        }
        Zval::Str(s) => pixel_from_color(vm, s.as_bytes()),
        other => {
            let s = vm.to_zstr(other)?;
            pixel_from_color(vm, s.as_bytes())
        }
    }
}

fn pixel_from_color(vm: &mut Vm, color: &[u8]) -> Option<PixelTmp> {
    let wand = unsafe { ffi::NewPixelWand() };
    let Some(c) = ffi::cstr(color) else {
        unsafe {
            ffi::DestroyPixelWand(wand);
        }
        throw_imagick(vm, "Unrecognized color string", 1);
        return None;
    };
    let ok = unsafe { ffi::PixelSetColor(wand, c.as_ptr()) };
    if ok == 0 {
        unsafe {
            ffi::DestroyPixelWand(wand);
        }
        throw_imagick(vm, "Unrecognized color string", 1);
        return None;
    }
    Some(PixelTmp { wand, owned: true })
}

pub(super) fn imagick_getimageformat(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    if !image_has_format(wand) {
        return throw_imagick(vm, "Image has no format", 1);
    }
    owned_magick_string(vm, unsafe { ffi::MagickGetImageFormat(wand) })
}

fn image_has_format(wand: *mut MagickWand) -> bool {
    let ptr = unsafe { ffi::MagickGetImageFormat(wand) };
    ffi::take_c_string(ptr).is_some_and(|b| !b.is_empty())
}

fn string_list(ptr: *mut *mut std::ffi::c_char, n: usize) -> Zval {
    let mut arr = ZArray::new();
    if !ptr.is_null() {
        for i in 0..n {
            let item = unsafe { *ptr.add(i) };
            if let Some(bytes) = ffi::take_c_string(item) {
                arr.push(Zval::str(ZStr::from_slice(&bytes)));
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(ptr as _);
        }
    }
    Zval::arr(arr)
}

// ---- Imagick core ----------------------------------------------------------

pub(super) fn imagick___construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    if !has_arg(args, 0) {
        return Zval::Null;
    }
    match arg(args, 0) {
        Zval::Null | Zval::Undef => Zval::Null,
        Zval::Bool(_) => throw_imagick(
            vm,
            "Constructor shouldn't be called with a boolean as the filename",
            1,
        ),
        Zval::Arr(a) => {
            let mut err = None;
            a.iter().for_each(|(_, v)| {
                if err.is_some() {
                    return;
                }
                let Some(s) = vm.to_zstr(&v) else {
                    err = Some(throw_imagick(vm, "Invalid filename provided", 1));
                    return;
                };
                let r = read_into(vm, wand, s.as_bytes(), false);
                if vm.exception.is_some() {
                    err = Some(r);
                }
            });
            err.unwrap_or(Zval::Bool(true))
        }
        other => {
            let Some(s) = vm.to_zstr(&other) else {
                return throw_imagick(vm, "Invalid filename provided", 1);
            };
            read_into(vm, wand, s.as_bytes(), false)
        }
    }
}

pub(super) fn imagick___tostring(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    if unsafe { ffi::MagickGetNumberImages(wand) } == 0 || !image_has_format(wand) {
        return Zval::empty_str();
    }
    let mut len = 0usize;
    let ptr = unsafe { ffi::MagickGetImageBlob(wand, &mut len) };
    match ffi::take_blob(ptr, len) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => Zval::empty_str(),
    }
}

pub(super) fn imagick_clone(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.error(
        8192,
        "Imagick::clone method is deprecated and it's use should be avoided",
    );
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let cloned = unsafe { ffi::CloneMagickWand(wand) };
    if cloned.is_null() {
        return wand_fail(vm, wand, "Cloning Imagick object failed");
    }
    wand::new_imagick(vm, cloned)
}

pub(super) fn imagick_readimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    read_into(vm, wand, str_arg(args, 0).as_bytes(), false)
}
pub(super) fn imagick_pingimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    read_into(vm, wand, str_arg(args, 0).as_bytes(), true)
}
pub(super) fn imagick_readimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(a) = array_arg(args, 0) else {
        return throw_imagick(vm, "Invalid filename provided", 1);
    };
    for (_, v) in a.iter() {
        let Some(s) = vm.to_zstr(&v) else {
            return throw_imagick(vm, "Invalid filename provided", 1);
        };
        let r = read_into(vm, wand, s.as_bytes(), false);
        if vm.exception.is_some() {
            return r;
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagick_readimageblob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let blob = str_arg(args, 0);
    let r = read_blob(vm, wand, blob.as_bytes(), false);
    if vm.exception.is_none()
        && has_arg(args, 1)
        && let Zval::Str(name) = arg(args, 1)
        && let Some(c) = c_path(name.as_bytes())
    {
        unsafe {
            ffi::MagickSetImageFilename(wand, c.as_ptr());
        }
    }
    r
}
pub(super) fn imagick_pingimageblob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    read_blob(vm, wand, str_arg(args, 0).as_bytes(), true)
}
pub(super) fn imagick_readimagefile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(bytes) = stream_bytes(vm, &arg(args, 0)) else {
        return throw_imagick(vm, "Unable to read image from the filehandle", 1);
    };
    read_blob(vm, wand, &bytes, false)
}
pub(super) fn imagick_pingimagefile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(bytes) = stream_bytes(vm, &arg(args, 0)) else {
        return throw_imagick(vm, "Unable to ping image from the filehandle", 1);
    };
    read_blob(vm, wand, &bytes, true)
}

pub(super) fn imagick_writeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let filename = if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        str_arg(args, 0).as_bytes().to_vec()
    } else {
        match ffi::take_c_string(unsafe { ffi::MagickGetImageFilename(wand) }) {
            Some(b) => b,
            None => return throw_imagick(vm, "No image filename specified", 1),
        }
    };
    if let Err(e) = check_write_path(vm, &filename) {
        return e;
    }
    let Some(c) = c_path(&filename) else {
        return throw_imagick(vm, "Invalid filename provided", 1);
    };
    let status = unsafe { ffi::MagickWriteImage(wand, c.as_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to write image")
}
pub(super) fn imagick_writeimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let filename = str_arg(args, 0);
    if let Err(e) = check_write_path(vm, filename.as_bytes()) {
        return e;
    }
    let Some(c) = c_path(filename.as_bytes()) else {
        return throw_imagick(vm, "Invalid filename provided", 1);
    };
    let adjoin = bool_arg(vm, args, 1, false) as i32;
    let status = unsafe { ffi::MagickWriteImages(wand, c.as_ptr(), adjoin) };
    bool_status_imagick(vm, wand, status, "Unable to write images")
}
pub(super) fn imagick_writeimagefile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_write_handle(vm, args, false)
}
pub(super) fn imagick_writeimagesfile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_write_handle(vm, args, true)
}
fn imagick_write_handle(vm: &mut Vm, args: &mut CallArgs, all: bool) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let orig_format = ffi::take_c_string(unsafe { ffi::MagickGetImageFormat(wand) });
    let orig_name = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null | Zval::Undef) {
        let fmt = str_arg(args, 1);
        let orig = ffi::take_c_string(unsafe { ffi::MagickGetImageFilename(wand) });
        let mut spec = fmt.as_bytes().to_vec();
        spec.push(b':');
        if let Some(c) = c_path(&spec) {
            unsafe {
                ffi::MagickSetImageFilename(wand, c.as_ptr());
            }
        }
        if let Some(c) = c_path(fmt.as_bytes()) {
            unsafe {
                ffi::MagickSetImageFormat(wand, c.as_ptr());
            }
        }
        orig
    } else {
        // PECL writeImageFile follows the wand filename, not setImageFormat().
        if let Some(name) = ffi::take_c_string(unsafe { ffi::MagickGetImageFilename(wand) })
            && let Some(fmt) = format_from_filename(&name)
            && let Some(c) = c_path(&fmt)
        {
            unsafe {
                ffi::MagickSetImageFormat(wand, c.as_ptr());
            }
        }
        None
    };
    let mut len = 0usize;
    let ptr = unsafe {
        if all {
            ffi::MagickGetImagesBlob(wand, &mut len)
        } else {
            ffi::MagickGetImageBlob(wand, &mut len)
        }
    };
    let Some(bytes) = ffi::take_blob(ptr, len) else {
        if let Some(fmt) = orig_format
            && let Some(c) = c_path(&fmt)
        {
            unsafe {
                ffi::MagickSetImageFormat(wand, c.as_ptr());
            }
        }
        return throw_imagick(vm, "Unable to write image to filehandle", 1);
    };
    let value = arg(args, 0);
    let Some(mut stream) = resource::stream_of(vm, &value) else {
        return throw_imagick(vm, "Unable to write image to filehandle", 1);
    };
    if stream.write(&bytes, vm).is_none() {
        if let Some(name) = orig_name
            && let Some(c) = c_path(&name)
        {
            unsafe {
                ffi::MagickSetImageFilename(wand, c.as_ptr());
            }
        }
        if let Some(fmt) = orig_format
            && let Some(c) = c_path(&fmt)
        {
            unsafe {
                ffi::MagickSetImageFormat(wand, c.as_ptr());
            }
        }
        return throw_imagick(vm, "Unable to write image to filehandle", 1);
    }
    if let Some(name) = orig_name
        && let Some(c) = c_path(&name)
    {
        unsafe {
            ffi::MagickSetImageFilename(wand, c.as_ptr());
        }
    }
    if let Some(fmt) = orig_format
        && let Some(c) = c_path(&fmt)
    {
        unsafe {
            ffi::MagickSetImageFormat(wand, c.as_ptr());
        }
    }
    Zval::Bool(true)
}

fn format_from_filename(name: &[u8]) -> Option<Vec<u8>> {
    if let Some(colon) = name.iter().position(|&b| b == b':')
        && colon > 0
        && !name[..colon].contains(&b'/')
        && !name[..colon].contains(&b'\\')
    {
        return Some(name[..colon].to_vec());
    }
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext = &name[dot + 1..];
    if ext.is_empty() {
        None
    } else {
        Some(ext.to_vec())
    }
}

pub(super) fn imagick_getimageblob(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    if !image_has_format(wand) {
        return throw_imagick(vm, "Image has no format", 1);
    }
    let mut len = 0usize;
    let ptr = unsafe { ffi::MagickGetImageBlob(wand, &mut len) };
    match ffi::take_blob(ptr, len) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => throw_imagick(
            vm,
            "Failed to get the image contents (empty or invalid image?)",
            1,
        ),
    }
}
pub(super) fn imagick_getimagesblob(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut len = 0usize;
    let ptr = unsafe { ffi::MagickGetImagesBlob(wand, &mut len) };
    match ffi::take_blob(ptr, len) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => throw_imagick(
            vm,
            "Failed to get the image contents (empty or invalid image?)",
            1,
        ),
    }
}

pub(super) fn imagick_newimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let cols = int_arg(args, 0, 0).max(0) as usize;
    let rows = int_arg(args, 1, 0).max(0) as usize;
    let Some(pixel) = pixel_from_zval(vm, &arg(args, 2)) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickNewImage(wand, cols, rows, pixel.wand) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to create new image");
    }
    if has_arg(args, 3) && !matches!(arg(args, 3), Zval::Null | Zval::Undef) {
        let fmt = str_arg(args, 3);
        if let Some(c) = c_path(fmt.as_bytes()) {
            unsafe {
                ffi::MagickSetImageFormat(wand, c.as_ptr());
            }
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagick_newpseudoimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let cols = int_arg(args, 0, 0);
    let rows = int_arg(args, 1, 0);
    if cols == 0 || rows == 0 {
        let allow = ext_kit::ini_str(vm, "imagick.allow_zero_dimension_images")
            .is_some_and(|v| ext_kit::parse_ini_bool(v.as_bytes()));
        if !allow {
            if cols == 0 {
                vm.error(
                    8192,
                    "Creating images with zero columns is deprecated. If you think you need to do this, please open an issue at https://phpimagick.com/issues",
                );
            }
            if rows == 0 {
                vm.error(
                    8192,
                    "Creating images with zero rows is deprecated. If you think you need to do this, please open an issue at https://phpimagick.com/issues",
                );
            }
        }
    }
    let cols = cols.max(0) as usize;
    let rows = rows.max(0) as usize;
    let fmt = str_arg(args, 2);
    if !fmt.as_bytes().contains(&b':') {
        return throw_imagick(vm, "Invalid pseudo format string", 1);
    }
    let status = unsafe { ffi::MagickSetSize(wand, cols, rows) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to create new pseudo image");
    }
    read_into(vm, wand, fmt.as_bytes(), false)
}

pub(super) fn imagick_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::ClearMagickWand(wand);
    }
    set_out_of_bound(vm, false);
    Zval::Bool(true)
}
pub(super) fn imagick_destroy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_clear(vm, args)
}

pub(super) fn imagick_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::MagickGetNumberImages(wand) } as i64)
}
pub(super) fn imagick_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(wand) = wand::imagick_wand(vm, false) {
        set_out_of_bound(vm, false);
        unsafe {
            ffi::MagickSetFirstIterator(wand);
        }
    }
    Zval::Null
}
pub(super) fn imagick_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_imagick(vm).map(Zval::Obj).unwrap_or(Zval::Null)
}
pub(super) fn imagick_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::MagickGetIteratorIndex(wand) } as i64)
}
pub(super) fn imagick_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    if unsafe { ffi::MagickNextImage(wand) } == 0 {
        set_out_of_bound(vm, true);
    }
    Zval::Null
}
pub(super) fn imagick_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let oob = vm
        .this()
        .and_then(|o| o.native::<ImagickData, _>(|d| d.next_out_of_bound))
        .unwrap_or(false);
    let _ = wand;
    Zval::Bool(!oob)
}

pub(super) fn imagick_setiteratorindex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let idx = int_arg(args, 0, 0) as isize;
    let status = unsafe { ffi::MagickSetIteratorIndex(wand, idx) };
    if status != 0 {
        set_out_of_bound(vm, false);
    }
    bool_status_imagick(vm, wand, status, "Unable to set image index")
}
pub(super) fn imagick_getiteratorindex(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    imagick_key(vm, _args)
}
pub(super) fn imagick_nextimage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::MagickNextImage(wand) } != 0)
}
pub(super) fn imagick_previousimage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::MagickPreviousImage(wand) } != 0)
}
pub(super) fn imagick_setfirstiterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetFirstIterator(wand);
    }
    set_out_of_bound(vm, false);
    Zval::Bool(true)
}
pub(super) fn imagick_setlastiterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetLastIterator(wand);
    }
    set_out_of_bound(vm, false);
    Zval::Bool(true)
}
pub(super) fn imagick_hasnextimage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::MagickHasNextImage(wand) } != 0)
}
pub(super) fn imagick_haspreviousimage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::MagickHasPreviousImage(wand) } != 0)
}

fn resize_like(vm: &mut Vm, args: &mut CallArgs, thumbnail: bool, scale: bool) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let width = match arg(args, 0) {
        Zval::Null => 0,
        _ => int_arg(args, 0, 0),
    };
    let height = match arg(args, 1) {
        Zval::Null => 0,
        _ => int_arg(args, 1, 0),
    };
    let (bestfit, fill, legacy, filter, blur) = if thumbnail {
        (
            bool_arg(vm, args, 2, false),
            bool_arg(vm, args, 3, false),
            bool_arg(vm, args, 4, false),
            0,
            1.0,
        )
    } else if scale {
        (
            bool_arg(vm, args, 2, false),
            false,
            bool_arg(vm, args, 3, false),
            0,
            1.0,
        )
    } else {
        (
            bool_arg(vm, args, 4, false),
            false,
            bool_arg(vm, args, 5, false),
            int_arg(args, 2, 0) as i32,
            float_arg(args, 3, 1.0),
        )
    };
    let fit = bestfit || (thumbnail && fill);
    let Some((nw, nh)) = thumbnail_dimensions(wand, fit, width, height, legacy) else {
        return throw_imagick(vm, "Invalid image geometry", 1);
    };
    let status = unsafe {
        if thumbnail {
            ffi::MagickThumbnailImage(wand, nw, nh)
        } else if scale {
            ffi::MagickScaleImage(wand, nw, nh)
        } else {
            ffi::phprs_MagickResizeImage(wand, nw, nh, filter, blur)
        }
    };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to resize image");
    }
    if thumbnail && bestfit && fill {
        let extent_x = if width > nw as i64 {
            (width - nw as i64) / 2
        } else {
            0
        };
        let extent_y = if height > nh as i64 {
            (height - nh as i64) / 2
        } else {
            0
        };
        let status = unsafe {
            ffi::MagickExtentImage(
                wand,
                width.max(1) as usize,
                height.max(1) as usize,
                -extent_x as isize,
                -extent_y as isize,
            )
        };
        return bool_status_imagick(vm, wand, status, "Unable to resize and fill image");
    }
    Zval::Bool(true)
}

pub(super) fn imagick_thumbnailimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    resize_like(vm, args, true, false)
}
pub(super) fn imagick_resizeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    resize_like(vm, args, false, false)
}
pub(super) fn imagick_scaleimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    resize_like(vm, args, false, true)
}
pub(super) fn imagick_adaptiveresizeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let width = int_arg(args, 0, 0);
    let height = int_arg(args, 1, 0);
    let bestfit = bool_arg(vm, args, 2, false);
    let legacy = bool_arg(vm, args, 3, false);
    let Some((nw, nh)) = thumbnail_dimensions(wand, bestfit, width, height, legacy) else {
        return throw_imagick(vm, "Invalid image geometry", 1);
    };
    let status = unsafe { ffi::MagickAdaptiveResizeImage(wand, nw, nh) };
    bool_status_imagick(vm, wand, status, "Unable to adaptive resize image")
}
pub(super) fn imagick_cropimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let w = int_arg(args, 0, 0).max(0) as usize;
    let h = int_arg(args, 1, 0).max(0) as usize;
    let x = int_arg(args, 2, 0) as isize;
    let y = int_arg(args, 3, 0) as isize;
    let status = unsafe { ffi::MagickCropImage(wand, w, h, x, y) };
    bool_status_imagick(vm, wand, status, "Unable to crop image")
}
pub(super) fn imagick_cropthumbnailimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let width = int_arg(args, 0, 0);
    let height = int_arg(args, 1, 0);
    let legacy = bool_arg(vm, args, 2, false);
    if width <= 0 || height <= 0 {
        return throw_imagick(vm, "Invalid image geometry", 1);
    }
    let ow = unsafe { ffi::MagickGetImageWidth(wand) } as i64;
    let oh = unsafe { ffi::MagickGetImageHeight(wand) } as i64;
    if ow <= 0 || oh <= 0 {
        return throw_imagick(vm, "Invalid image geometry", 1);
    }
    let (nw, nh, x, y) = {
        let rx = width as f64 / ow as f64;
        let ry = height as f64 / oh as f64;
        if rx > ry {
            let nh = if legacy {
                (rx * oh as f64) as i64
            } else {
                im_round(rx * oh as f64)
            };
            (width, nh, 0, (nh - height) / 2)
        } else {
            let nw = if legacy {
                (ry * ow as f64) as i64
            } else {
                im_round(ry * ow as f64)
            };
            (nw, height, (nw - width) / 2, 0)
        }
    };
    let status = unsafe { ffi::MagickThumbnailImage(wand, nw as usize, nh as usize) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to crop thumbnail");
    }
    let status = unsafe {
        ffi::MagickCropImage(
            wand,
            width as usize,
            height as usize,
            x as isize,
            y as isize,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to crop thumbnail")
}

pub(super) fn imagick_getimagegeometry(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "width",
        Zval::Long(unsafe { ffi::MagickGetImageWidth(wand) } as i64),
    );
    ext_kit::put(
        &mut a,
        "height",
        Zval::Long(unsafe { ffi::MagickGetImageHeight(wand) } as i64),
    );
    Zval::arr(a)
}

pub(super) fn imagick_compositeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(other) = arg(args, 0) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let Some(src) = wand::wand_of_obj(&other) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let compose = int_arg(args, 1, 0) as i32;
    let x = int_arg(args, 2, 0) as isize;
    let y = int_arg(args, 3, 0) as isize;
    let channel = int_arg(args, 4, 134217727) as i32;
    let status = unsafe { ffi::MagickCompositeImageChannel(wand, channel, src, compose, x, y) };
    bool_status_imagick(vm, wand, status, "Unable to composite image")
}

fn layer_wand(
    vm: &mut Vm,
    f: unsafe extern "C" fn(*mut MagickWand) -> *mut MagickWand,
    msg: &str,
) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe { f(wand) };
    if out.is_null() {
        wand_fail(vm, wand, msg)
    } else {
        wand::new_imagick(vm, out)
    }
}

pub(super) fn imagick_coalesceimages(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    layer_wand(vm, ffi::MagickCoalesceImages, "Unable to coalesce images")
}
pub(super) fn imagick_flattenimages(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetFirstIterator(wand);
    }
    let out = unsafe { ffi::MagickMergeImageLayers(wand, 14) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to flatten images")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_averageimages(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetIteratorIndex(wand, 0);
    }
    let out = unsafe { ffi::MagickEvaluateImages(wand, 14) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to average images")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_mosaicimages(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetFirstIterator(wand);
    }
    let out = unsafe { ffi::MagickMergeImageLayers(wand, 15) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to mosaic images")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_deconstructimages(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    layer_wand(
        vm,
        ffi::MagickDeconstructImages,
        "Unable to deconstruct images",
    )
}
pub(super) fn imagick_optimizeimagelayers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    layer_wand(
        vm,
        ffi::MagickOptimizeImageLayers,
        "Unable to optimize image layers",
    )
}
pub(super) fn imagick_mergeimagelayers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let method = int_arg(args, 0, 0) as i32;
    let out = unsafe { ffi::MagickMergeImageLayers(wand, method) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to merge image layers")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_compareimagelayers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let metric = int_arg(args, 0, 0) as i32;
    let out = unsafe { ffi::MagickCompareImagesLayers(wand, metric) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to compare image layers")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_appendimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let stack = bool_arg(vm, args, 0, false) as i32;
    let out = unsafe { ffi::MagickAppendImages(wand, stack) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to append images")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_morphimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let n = int_arg(args, 0, 0).max(0) as usize;
    let out = unsafe { ffi::MagickMorphImages(wand, n) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to morph images")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_getimage(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    layer_wand(vm, ffi::MagickGetImage, "Unable to get image")
}
pub(super) fn imagick_addimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Zval::Obj(other) = arg(args, 0) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let Some(src) = wand::wand_of_obj(&other) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let status = unsafe { ffi::MagickAddImage(wand, src) };
    bool_status_imagick(vm, wand, status, "Unable to add image")
}
pub(super) fn imagick_setimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Zval::Obj(other) = arg(args, 0) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let Some(src) = wand::wand_of_obj(&other) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let status = unsafe { ffi::MagickSetImage(wand, src) };
    bool_status_imagick(vm, wand, status, "Unable to set image")
}

pub(super) fn imagick_compareimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(other) = arg(args, 0) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let Some(src) = wand::wand_of_obj(&other) else {
        return throw_imagick(vm, "Imagick object required", 1);
    };
    let metric = int_arg(args, 1, 0) as i32;
    let mut distortion = 0.0;
    let out = unsafe { ffi::MagickCompareImages(wand, src, metric, &mut distortion) };
    if out.is_null() {
        return wand_fail(vm, wand, "Unable to compare images");
    }
    let mut a = ZArray::new();
    a.push(wand::new_imagick(vm, out));
    a.push(Zval::Double(distortion));
    Zval::arr(a)
}

pub(super) fn imagick_drawimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let status = unsafe { ffi::MagickDrawImage(wand, dw) };
    bool_status_imagick(vm, wand, status, "Unable to draw image")
}
pub(super) fn imagick_annotateimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let x = float_arg(args, 1, 0.0);
    let y = float_arg(args, 2, 0.0);
    let angle = float_arg(args, 3, 0.0);
    let text = str_arg(args, 4);
    let Some(c) = c_path(text.as_bytes()) else {
        return throw_imagick(vm, "Invalid annotation text", 1);
    };
    let status = unsafe { ffi::MagickAnnotateImage(wand, dw, x, y, angle, c.as_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to annotate image")
}

fn color_method(
    vm: &mut Vm,
    args: &mut CallArgs,
    idx: usize,
    f: impl FnOnce(*mut MagickWand, *mut PixelWand) -> i32,
    msg: &str,
) -> Zval {
    color_method_ex(vm, args, idx, f, msg, true)
}

fn color_method_ex(
    vm: &mut Vm,
    args: &mut CallArgs,
    idx: usize,
    f: impl FnOnce(*mut MagickWand, *mut PixelWand) -> i32,
    msg: &str,
    empty_check: bool,
) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, empty_check) else {
        return Zval::Null;
    };
    let Some(pixel) = pixel_from_zval(vm, &arg(args, idx)) else {
        return Zval::Null;
    };
    let status = f(wand, pixel.wand);
    bool_status_imagick(vm, wand, status, msg)
}

pub(super) fn imagick_borderimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = int_arg(args, 1, 0).max(0) as usize;
    let h = int_arg(args, 2, 0).max(0) as usize;
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickBorderImage(wand, p, w, h, 54) },
        "Unable to border image",
    )
}
pub(super) fn imagick_rotateimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let deg = float_arg(args, 1, 0.0);
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickRotateImage(wand, p, deg) },
        "Unable to rotate image",
    )
}
pub(super) fn imagick_colorizeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(c1) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let legacy = bool_arg(vm, args, 2, false);
    let c2 = if legacy {
        let opacity = float_arg(args, 1, 0.0);
        let pw = unsafe { ffi::NewPixelWand() };
        unsafe {
            ffi::phprs_PixelSetAlpha(pw, opacity);
        }
        PixelTmp {
            wand: pw,
            owned: true,
        }
    } else {
        let Some(c2) = pixel_from_zval(vm, &arg(args, 1)) else {
            return Zval::Null;
        };
        c2
    };
    let status = if legacy {
        let pw = unsafe { ffi::ClonePixelWand(c1.wand) };
        unsafe {
            ffi::phprs_PixelSetAlpha(pw, ffi::phprs_PixelGetAlpha(c2.wand));
        }
        let status = unsafe { ffi::MagickColorizeImage(wand, pw, pw) };
        unsafe {
            ffi::DestroyPixelWand(pw);
        }
        status
    } else {
        unsafe { ffi::MagickColorizeImage(wand, c1.wand, c2.wand) }
    };
    bool_status_imagick(vm, wand, status, "Unable to colorize image")
}
pub(super) fn imagick_setimagebackgroundcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickSetImageBackgroundColor(wand, p) },
        "Unable to set image background color",
    )
}
pub(super) fn imagick_setbackgroundcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method_ex(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickSetBackgroundColor(wand, p) },
        "Unable to set background color",
        false,
    )
}

pub(super) fn imagick_setfont(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let font = str_arg(args, 0);
    if font.as_bytes().is_empty() {
        return throw_imagick(vm, "Can not set empty font", 1);
    }
    if (font.as_bytes().contains(&b'/') || font.as_bytes().contains(&b'\\'))
        && let Err(e) = check_read_path(vm, font.as_bytes())
    {
        return e;
    }
    let Some(c) = c_path(font.as_bytes()) else {
        return throw_imagick(vm, "Unable to set font", 1);
    };
    let status = unsafe { ffi::MagickSetFont(wand, c.as_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to set font")
}

pub(super) fn imagick_roundcornersimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_roundcorners(vm, args)
}
pub(super) fn imagick_roundcorners(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let xr = float_arg(args, 0, 0.0);
    let yr = float_arg(args, 1, 0.0);
    let stroke = float_arg(args, 2, 10.0);
    let displace = float_arg(args, 3, 5.0);
    let corr = float_arg(args, 4, -6.0);
    let w = unsafe { ffi::MagickGetImageWidth(wand) } as f64;
    let h = unsafe { ffi::MagickGetImageHeight(wand) } as f64;
    let draw = unsafe { ffi::NewDrawingWand() };
    let white = unsafe { ffi::NewPixelWand() };
    let black = unsafe { ffi::NewPixelWand() };
    unsafe {
        ffi::PixelSetColor(white, c"white".as_ptr());
        ffi::PixelSetColor(black, c"black".as_ptr());
        ffi::DrawSetFillColor(draw, white);
        ffi::DrawRoundRectangle(draw, displace, displace, w + corr, h + corr, xr, yr);
        ffi::DrawSetStrokeColor(draw, black);
        ffi::DrawSetStrokeWidth(draw, stroke);
    }
    let status = unsafe { ffi::MagickDrawImage(wand, draw) };
    unsafe {
        ffi::DestroyDrawingWand(draw);
        ffi::DestroyPixelWand(white);
        ffi::DestroyPixelWand(black);
    }
    bool_status_imagick(vm, wand, status, "Unable to round corners")
}

// profiles / properties
pub(super) fn imagick_getimageprofile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let Some(c) = c_path(name.as_bytes()) else {
        return throw_imagick(vm, "Invalid profile name", 1);
    };
    let mut len = 0usize;
    let ptr = unsafe { ffi::MagickGetImageProfile(wand, c.as_ptr(), &mut len) };
    match ffi::take_blob(ptr, len) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
pub(super) fn imagick_setimageprofile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let profile = str_arg(args, 1);
    let Some(c) = c_path(name.as_bytes()) else {
        return throw_imagick(vm, "Invalid profile name", 1);
    };
    let status = unsafe {
        ffi::MagickProfileImage(
            wand,
            c.as_ptr(),
            profile.as_bytes().as_ptr() as _,
            profile.as_bytes().len(),
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to set image profile")
}
pub(super) fn imagick_profileimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let Some(c) = c_path(name.as_bytes()) else {
        return throw_imagick(vm, "Invalid profile name", 1);
    };
    let (ptr, len) = match arg(args, 1) {
        Zval::Null | Zval::Undef => (std::ptr::null(), 0usize),
        other => {
            let s = vm.to_zstr(&other).unwrap_or_default();
            (s.as_bytes().as_ptr(), s.as_bytes().len())
        }
    };
    let status = unsafe { ffi::MagickProfileImage(wand, c.as_ptr(), ptr as _, len) };
    bool_status_imagick(vm, wand, status, "Unable to profile image")
}
pub(super) fn imagick_removeimageprofile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let Some(c) = c_path(name.as_bytes()) else {
        return throw_imagick(vm, "Invalid profile name", 1);
    };
    let mut len = 0usize;
    let ptr = unsafe { ffi::MagickRemoveImageProfile(wand, c.as_ptr(), &mut len) };
    match ffi::take_blob(ptr, len) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
pub(super) fn imagick_getimageprofiles(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let include = bool_arg(vm, args, 1, true);
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_image_profiles(wand, c.as_ptr(), &mut n) };
    let mut arr = ZArray::new();
    if !list.is_null() {
        for i in 0..n {
            let name_ptr = unsafe { *list.add(i) };
            if let Some(name) = ffi::take_c_string(name_ptr) {
                if include && let Some(cn) = c_path(&name) {
                    let mut len = 0usize;
                    let p = unsafe { ffi::MagickGetImageProfile(wand, cn.as_ptr(), &mut len) };
                    if let Some(bytes) = ffi::take_blob(p, len) {
                        arr.set(Key::from_bytes(&name), Zval::str(ZStr::from_slice(&bytes)));
                        continue;
                    }
                }
                arr.set(Key::from_bytes(&name), Zval::str(ZStr::from_slice(&name)));
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(list as _);
        }
    }
    Zval::arr(arr)
}

pub(super) fn imagick_getimageproperty(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let Some(c) = c_path(name.as_bytes()) else {
        return Zval::Bool(false);
    };
    owned_magick_string(vm, unsafe { ffi::MagickGetImageProperty(wand, c.as_ptr()) })
}
pub(super) fn imagick_setimageproperty(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let value = str_arg(args, 1);
    let (Some(cn), Some(cv)) = (c_path(name.as_bytes()), c_path(value.as_bytes())) else {
        return throw_imagick(vm, "Invalid property", 1);
    };
    let status = unsafe { ffi::MagickSetImageProperty(wand, cn.as_ptr(), cv.as_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to set image property")
}
pub(super) fn imagick_deleteimageproperty(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let name = str_arg(args, 0);
    let Some(c) = c_path(name.as_bytes()) else {
        return Zval::Bool(false);
    };
    let status = unsafe { ffi::MagickDeleteImageProperty(wand, c.as_ptr()) };
    Zval::Bool(status != 0)
}
pub(super) fn imagick_getimageproperties(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let include = bool_arg(vm, args, 1, true);
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_image_properties(wand, c.as_ptr(), &mut n) };
    let mut arr = ZArray::new();
    if !list.is_null() {
        for i in 0..n {
            let name_ptr = unsafe { *list.add(i) };
            if let Some(name) = ffi::take_c_string(name_ptr) {
                if include && let Some(cn) = c_path(&name) {
                    let val = ffi::take_c_string(unsafe {
                        ffi::MagickGetImageProperty(wand, cn.as_ptr())
                    })
                    .unwrap_or_default();
                    arr.set(Key::from_bytes(&name), Zval::str(ZStr::from_slice(&val)));
                    continue;
                }
                arr.push(Zval::str(ZStr::from_slice(&name)));
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(list as _);
        }
    }
    Zval::arr(arr)
}

pub(super) fn imagick_identifyformat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let fmt = str_arg(args, 0);
    let Some(c) = c_path(fmt.as_bytes()) else {
        return throw_imagick(vm, "Invalid format", 1);
    };
    owned_magick_string(vm, unsafe { ffi::phprs_identify_format(wand, c.as_ptr()) })
}

pub(super) fn imagick_identifyimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let append = bool_arg(vm, args, 0, false);
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "imageName",
        owned_magick_string(vm, unsafe { ffi::MagickGetImageFilename(wand) }),
    );
    let format = ffi::take_c_string(unsafe { ffi::MagickGetImageFormat(wand) }).unwrap_or_default();
    if format.is_empty() {
        ext_kit::put(&mut a, "mimetype", Zval::str(ZStr::from_slice(b"unknown")));
    } else if let Some(c) = c_path(&format) {
        match ffi::take_c_string(unsafe { ffi::phprs_to_mime(c.as_ptr()) }) {
            Some(mime) => ext_kit::put(&mut a, "mimetype", Zval::str(ZStr::from_slice(&mime))),
            None => ext_kit::put(&mut a, "mimetype", Zval::str(ZStr::from_slice(b"unknown"))),
        }
    } else {
        ext_kit::put(&mut a, "mimetype", Zval::str(ZStr::from_slice(b"unknown")));
    }
    let identify =
        ffi::take_c_string(unsafe { ffi::MagickIdentifyImage(wand) }).unwrap_or_default();
    let keys = [
        (b"Format: ".as_slice(), "format"),
        (b"Units: ".as_slice(), "units"),
        (b"Type: ".as_slice(), "type"),
        (b"Colorspace: ".as_slice(), "colorSpace"),
        (b"Filesize: ".as_slice(), "fileSize"),
        (b"Compression: ".as_slice(), "compression"),
    ];
    let mut found = 0usize;
    for line in identify.split(|b| *b == b'\n' || *b == b'\r') {
        if found >= keys.len() {
            break;
        }
        let trimmed = line.trim_ascii();
        for (prefix, name) in keys {
            if trimmed.starts_with(prefix) {
                ext_kit::put(
                    &mut a,
                    name,
                    Zval::str(ZStr::from_slice(&trimmed[prefix.len()..])),
                );
                found += 1;
            }
        }
    }
    let mut geo = ZArray::new();
    ext_kit::put(
        &mut geo,
        "width",
        Zval::Long(unsafe { ffi::MagickGetImageWidth(wand) } as i64),
    );
    ext_kit::put(
        &mut geo,
        "height",
        Zval::Long(unsafe { ffi::MagickGetImageHeight(wand) } as i64),
    );
    ext_kit::put(&mut a, "geometry", Zval::arr(geo));
    let mut x = 0.0;
    let mut y = 0.0;
    if unsafe { ffi::MagickGetImageResolution(wand, &mut x, &mut y) } != 0 {
        let mut res = ZArray::new();
        ext_kit::put(&mut res, "x", Zval::Double(x));
        ext_kit::put(&mut res, "y", Zval::Double(y));
        ext_kit::put(&mut a, "resolution", Zval::arr(res));
    }
    ext_kit::put(
        &mut a,
        "signature",
        owned_magick_string(vm, unsafe { ffi::MagickGetImageSignature(wand) }),
    );
    if append {
        ext_kit::put(&mut a, "rawOutput", Zval::str(ZStr::from_slice(&identify)));
    }
    Zval::arr(a)
}

pub(super) fn imagick_queryformats(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_query_formats(c.as_ptr(), &mut n) };
    string_list(list, n)
}
pub(super) fn imagick_queryfonts(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_query_fonts(c.as_ptr(), &mut n) };
    string_list(list, n)
}
pub(super) fn imagick_getversion(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "versionNumber",
        Zval::Long(ffi::lib_version() as i64),
    );
    ext_kit::put(
        &mut a,
        "versionString",
        Zval::str(ZStr::from_slice(ffi::version_string().as_bytes())),
    );
    Zval::arr(a)
}
pub(super) fn imagick_getcopyright(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::str(ZStr::from_slice(ffi::copyright().as_bytes()))
}
pub(super) fn imagick_getreleasedate(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::str(ZStr::from_slice(ffi::release_date().as_bytes()))
}
pub(super) fn imagick_getpackagename(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::str(ZStr::from_slice(b"ImageMagick"))
}
pub(super) fn imagick_getconfigureoptions(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_query_configure_options(c.as_ptr(), &mut n) };
    let mut arr = ZArray::new();
    if !list.is_null() {
        for i in 0..n {
            let item = unsafe { *list.add(i) };
            if item.is_null() {
                continue;
            }
            let key = unsafe { std::ffi::CStr::from_ptr(item) }
                .to_bytes()
                .to_vec();
            let value = unsafe { ffi::phprs_query_configure_option(item) };
            let val = ffi::take_c_string(value).unwrap_or_default();
            ext_kit::put(
                &mut arr,
                &String::from_utf8_lossy(&key),
                Zval::str(ZStr::from_slice(&val)),
            );
            unsafe {
                ffi::MagickRelinquishMemory(item as _);
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(list as _);
        }
    }
    Zval::arr(arr)
}
pub(super) fn imagick_getfeatures(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::str(ZStr::from_slice(ffi::version_string().as_bytes()))
}
pub(super) fn imagick_queryconfigureoptions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_getconfigureoptions(vm, args)
}
pub(super) fn imagick_queryconfigureoption(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_getconfigureoptions(vm, args)
}

pub(super) fn imagick_getquantumrange(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "quantumRangeLong",
        Zval::Long(ffi::quantum_range_long()),
    );
    ext_kit::put(
        &mut a,
        "quantumRangeString",
        Zval::Long(ffi::quantum_range_long()),
    );
    Zval::arr(a)
}
pub(super) fn imagick_getquantumdepth(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "quantumDepthLong",
        Zval::Long(ffi::quantum_depth() as i64),
    );
    ext_kit::put(
        &mut a,
        "quantumDepthString",
        Zval::str(ZStr::from_slice(
            format!("Q{}", ffi::quantum_depth()).as_bytes(),
        )),
    );
    Zval::arr(a)
}
pub(super) fn imagick_sepiatoneimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let threshold = float_arg(args, 0, 0.0) * ffi::quantum_range_long() as f64 / 100.0;
    let status = unsafe { ffi::MagickSepiaToneImage(wand, threshold) };
    bool_status_imagick(vm, wand, status, "Unable to sepia tone image")
}
pub(super) fn imagick_getfont(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let ptr = unsafe { ffi::MagickGetFont(wand) };
    match ffi::take_c_string(ptr) {
        Some(bytes) => Zval::str(ZStr::from_slice(&bytes)),
        None => Zval::Bool(false),
    }
}
pub(super) fn imagick_getquantum(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    Zval::Long(unsafe { ffi::phprs_quantum_range() } as i64)
}
pub(super) fn imagick_gethdrienabled(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(ffi::hdri_enabled())
}

pub(super) fn imagick_setoption(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let k = str_arg(args, 0);
    let v = str_arg(args, 1);
    let (Some(ck), Some(cv)) = (c_path(k.as_bytes()), c_path(v.as_bytes())) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::MagickSetOption(wand, ck.as_ptr(), cv.as_ptr()) } != 0)
}
pub(super) fn imagick_getoption(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let k = str_arg(args, 0);
    let Some(ck) = c_path(k.as_bytes()) else {
        return Zval::Bool(false);
    };
    owned_magick_string(vm, unsafe { ffi::MagickGetOption(wand, ck.as_ptr()) })
}
pub(super) fn imagick_setoptions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(opts) = array_arg(args, 0) else {
        return Zval::Bool(false);
    };
    for (k, v) in opts.iter() {
        let key = match &*k {
            Key::Str(s) => s.clone(),
            Key::Int(i) => ZStr::from_slice(i.to_string().as_bytes()),
        };
        let Some(wand) = wand::imagick_wand(vm, false) else {
            return Zval::Null;
        };
        if let (Some(ck), Some(cv)) = (
            c_path(key.as_bytes()),
            vm.to_zstr(&v).and_then(|s| c_path(s.as_bytes())),
        ) {
            unsafe {
                ffi::MagickSetOption(wand, ck.as_ptr(), cv.as_ptr());
            }
        }
    }
    Zval::Bool(true)
}

pub(super) fn imagick_setresourcelimit(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let ty = int_arg(args, 0, 0) as i32;
    let limit = int_arg(args, 1, 0) as u64;
    Zval::Bool(unsafe { ffi::MagickSetResourceLimit(ty, limit) } != 0)
}
pub(super) fn imagick_getresourcelimit(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let ty = int_arg(args, 0, 0) as i32;
    Zval::Double(unsafe { ffi::MagickGetResourceLimit(ty) } as f64)
}
pub(super) fn imagick_setregistry(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let k = str_arg(args, 0);
    let v = str_arg(args, 1);
    let (Some(ck), Some(cv)) = (c_path(k.as_bytes()), c_path(v.as_bytes())) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::phprs_set_registry(ck.as_ptr(), cv.as_ptr()) } != 0)
}
pub(super) fn imagick_getregistry(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let k = str_arg(args, 0);
    let Some(ck) = c_path(k.as_bytes()) else {
        return Zval::Bool(false);
    };
    let ptr = unsafe { ffi::phprs_get_registry(ck.as_ptr()) };
    match ffi::take_c_string(ptr) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
pub(super) fn imagick_listregistry(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_list_registry(&mut n) };
    let mut arr = ZArray::new();
    if !list.is_null() {
        for i in 0..n {
            let item = unsafe { *list.add(i) };
            if item.is_null() {
                continue;
            }
            let key = unsafe { std::ffi::CStr::from_ptr(item) }
                .to_bytes()
                .to_vec();
            let value = unsafe { ffi::phprs_get_registry(item) };
            if let Some(bytes) = ffi::take_c_string(value) {
                ext_kit::put(
                    &mut arr,
                    &String::from_utf8_lossy(&key),
                    Zval::str(ZStr::from_slice(&bytes)),
                );
            }
        }
        unsafe {
            ffi::phprs_free_registry_list(list, n);
        }
    }
    Zval::arr(arr)
}
pub(super) fn imagick_setprogressmonitor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::progress::set_progress_monitor(vm, args)
}
pub(super) fn imagick_setimageprogressmonitor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::progress::set_image_progress_monitor(vm, args)
}
pub(super) fn imagick_animateimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let server = str_arg(args, 0);
    let Some(c) = c_path(server.as_bytes()) else {
        return throw_imagick(vm, "Unable to animate images", 1);
    };
    Zval::Bool(unsafe { ffi::phprs_MagickAnimateImages(wand, c.as_ptr()) } != 0)
}
pub(super) fn imagick_subimagematch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::progress::subimage_match(vm, args)
}
pub(super) fn imagick_similarityimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_subimagematch(vm, args)
}
pub(super) fn imagick_getantialias(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::phprs_MagickGetAntialias(wand) } != 0)
}
pub(super) fn imagick_setimagevirtualpixelmethod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let method = int_arg(args, 0, 0) as i32;
    let _ = unsafe { ffi::phprs_MagickSetImageVirtualPixelMethod(wand, method) };
    Zval::Bool(true)
}
pub(super) fn imagick_solarizeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickSolarizeImage(wand, float_arg(args, 0, 0.0)) };
    bool_status_imagick(vm, wand, status, "Unable to solarize image")
}

pub(super) fn imagick_getimagehistogram(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut n = 0usize;
    let pixels = unsafe { ffi::phprs_image_histogram(wand, &mut n) };
    let mut arr = ZArray::new();
    if !pixels.is_null() {
        for i in 0..n {
            let pw = unsafe { *pixels.add(i) };
            arr.push(wand::new_pixel(
                vm,
                unsafe { ffi::ClonePixelWand(pw) },
                false,
            ));
        }
        unsafe {
            ffi::phprs_destroy_pixel_wands(pixels, n);
        }
    }
    Zval::arr(arr)
}

pub(super) fn imagick_evaluateimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let op = int_arg(args, 0, 0) as i32;
    let constant = float_arg(args, 1, 0.0);
    let channel = int_arg(args, 2, 134217727) as i32;
    let status = unsafe { ffi::MagickEvaluateImageChannel(wand, channel, op, constant) };
    bool_status_imagick(vm, wand, status, "Unable to evaluate image")
}
pub(super) fn imagick_functionimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let func = int_arg(args, 0, 0) as i32;
    let Some(arr) = array_arg(args, 1) else {
        return throw_imagick(vm, "Function parameters must be an array", 1);
    };
    let mut params = Vec::new();
    for (_, v) in arr.iter() {
        params.push(crate::vm::ops::to_double(&v));
    }
    let channel = int_arg(args, 2, 134217727) as i32;
    let status = unsafe {
        ffi::MagickFunctionImageChannel(
            wand,
            channel,
            func,
            params.len(),
            params.as_ptr() as *mut f64,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to apply function")
}
pub(super) fn imagick_fximage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let expr = str_arg(args, 0);
    let channel = int_arg(args, 1, 134217727) as i32;
    let Some(c) = c_path(expr.as_bytes()) else {
        return throw_imagick(vm, "Invalid fx expression", 1);
    };
    let _ = channel;
    let out = unsafe { ffi::MagickFxImage(wand, c.as_ptr()) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to apply fx expression")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_montageimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let tile = str_arg(args, 1);
    let thumb = str_arg(args, 2);
    let frame = str_arg(args, 4);
    let (Some(ct), Some(cth), Some(cf)) = (
        c_path(tile.as_bytes()),
        c_path(thumb.as_bytes()),
        c_path(frame.as_bytes()),
    ) else {
        return throw_imagick(vm, "Invalid montage geometry", 1);
    };
    let out = unsafe {
        ffi::MagickMontageImage(
            wand,
            dw,
            ct.as_ptr(),
            cth.as_ptr(),
            int_arg(args, 3, 0) as i32,
            cf.as_ptr(),
        )
    };
    if out.is_null() {
        wand_fail(vm, wand, "Montage image failed")
    } else {
        wand::new_imagick(vm, out)
    }
}

fn other_wand(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<*mut MagickWand> {
    let Zval::Obj(o) = arg(args, i) else {
        throw_imagick(vm, "Imagick object required", 1);
        return None;
    };
    wand::wand_of_obj(&o)
}

pub(super) fn imagick_polaroidimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let caption = if has_arg(args, 2) {
        str_arg(args, 2)
    } else {
        ZStr::from_slice(b"")
    };
    let Some(c) = c_path(caption.as_bytes()) else {
        return throw_imagick(vm, "Invalid polaroid caption", 1);
    };
    let angle = if has_arg(args, 3) {
        float_arg(args, 3, 0.0)
    } else {
        float_arg(args, 1, 0.0)
    };
    let method = int_arg(args, 3, 0) as i32;
    let status = unsafe { ffi::MagickPolaroidImage(wand, dw, c.as_ptr(), angle, method) };
    bool_status_imagick(vm, wand, status, "Unable to apply polaroid effect")
}
pub(super) fn imagick_polaroidwithtextandmethod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_polaroidimage(vm, args)
}
pub(super) fn imagick_clutimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(clut) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let channel = int_arg(args, 1, 134217727) as i32;
    let status = unsafe { ffi::MagickClutImageChannel(wand, channel, clut) };
    bool_status_imagick(vm, wand, status, "Unable to clut image")
}
pub(super) fn imagick_clutimagewithinterpolate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_clutimage(vm, args)
}
pub(super) fn imagick_haldclutimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(clut) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let channel = int_arg(args, 1, 134217727) as i32;
    let status = unsafe { ffi::MagickHaldClutImageChannel(wand, channel, clut) };
    bool_status_imagick(vm, wand, status, "Unable to hald clut image")
}
pub(super) fn imagick_remapimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(rep) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let dither = int_arg(args, 1, 0) as i32;
    let status = unsafe { ffi::MagickRemapImage(wand, rep, dither) };
    bool_status_imagick(vm, wand, status, "Unable to remap image")
}
pub(super) fn imagick_orderedditherimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let fmt = str_arg(args, 0);
    let Some(c) = c_path(fmt.as_bytes()) else {
        return throw_imagick(vm, "Invalid dither format", 1);
    };
    let status = unsafe { ffi::MagickOrderedDitherImage(wand, c.as_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to ordered dither image")
}
pub(super) fn imagick_affinetransformimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let status = unsafe { ffi::MagickAffineTransformImage(wand, dw) };
    bool_status_imagick(vm, wand, status, "Unable to affine transform image")
}
pub(super) fn imagick_steganoimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(wm) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let offset = int_arg(args, 1, 0) as isize;
    let out = unsafe { ffi::MagickSteganoImage(wand, wm, offset) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to stegano image")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_textureimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(tex) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let out = unsafe { ffi::MagickTextureImage(wand, tex) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to texture image")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_stereoimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(off) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let out = unsafe { ffi::MagickStereoImage(wand, off) };
    if out.is_null() {
        wand_fail(vm, wand, "Unable to stereo image")
    } else {
        wand::new_imagick(vm, out)
    }
}
pub(super) fn imagick_convolveimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(k) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickKernel object required", 1);
    };
    let Some(kernel) = wand::kernel_of_obj(&k) else {
        return throw_imagick(vm, "ImagickKernel object required", 1);
    };
    let channel = int_arg(args, 1, 134217727) as i32;
    let status = unsafe { ffi::MagickConvolveImageChannel(wand, channel, kernel) };
    bool_status_imagick(vm, wand, status, "Unable to convolve image")
}
pub(super) fn imagick_morphology(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let method = int_arg(args, 0, 0) as i32;
    let iterations = int_arg(args, 1, 1) as isize;
    let Zval::Obj(k) = arg(args, 2) else {
        return throw_imagick(vm, "ImagickKernel object required", 1);
    };
    let Some(kernel) = wand::kernel_of_obj(&k) else {
        return throw_imagick(vm, "ImagickKernel object required", 1);
    };
    let channel = int_arg(args, 3, 134217727) as i32;
    let status =
        unsafe { ffi::MagickMorphologyImageChannel(wand, channel, method, iterations, kernel) };
    bool_status_imagick(vm, wand, status, "Unable to apply morphology")
}

pub(super) fn imagick_getpixeliterator(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let it = unsafe { ffi::NewPixelIterator(wand) };
    if it.is_null() {
        wand_fail(vm, wand, "Unable to create pixel iterator")
    } else {
        wand::new_iterator(vm, it)
    }
}
pub(super) fn imagick_getpixelregioniterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let x = int_arg(args, 0, 0) as isize;
    let y = int_arg(args, 1, 0) as isize;
    let c = int_arg(args, 2, 0).max(0) as usize;
    let r = int_arg(args, 3, 0).max(0) as usize;
    let it = unsafe { ffi::NewPixelRegionIterator(wand, x, y, c, r) };
    if it.is_null() {
        wand_fail(vm, wand, "Unable to create pixel region iterator")
    } else {
        wand::new_iterator(vm, it)
    }
}
pub(super) fn imagick_getimagemimetype(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    if !image_has_format(wand) {
        return throw_imagick(vm, "Image has no format", 1);
    }
    let format = ffi::take_c_string(unsafe { ffi::MagickGetImageFormat(wand) }).unwrap_or_default();
    let Some(c) = c_path(&format) else {
        return throw_imagick(vm, "Unable to get image mime-type", 1);
    };
    owned_magick_string(vm, unsafe { ffi::phprs_to_mime(c.as_ptr()) })
}
pub(super) fn imagick_removeimage(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickRemoveImage(wand) };
    bool_status_imagick(vm, wand, status, "Unable to remove image")
}
pub(super) fn imagick_getimagesize(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut len = 0u64;
    unsafe {
        ffi::MagickGetImageLength(wand, &mut len);
    }
    Zval::Long(len as i64)
}
pub(super) fn imagick_getimageresolution(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut x = 0.0;
    let mut y = 0.0;
    unsafe {
        ffi::MagickGetImageResolution(wand, &mut x, &mut y);
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "x", Zval::Double(x));
    ext_kit::put(&mut a, "y", Zval::Double(y));
    Zval::arr(a)
}
pub(super) fn imagick_getresolution(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let mut x = 0.0;
    let mut y = 0.0;
    let status = unsafe { ffi::MagickGetResolution(wand, &mut x, &mut y) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to getResolution");
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "x", Zval::Double(x));
    ext_kit::put(&mut a, "y", Zval::Double(y));
    Zval::arr(a)
}
pub(super) fn imagick_getimagelength(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagick_getimagesize(vm, a)
}
pub(super) fn imagick_houghlineimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickHoughLineImage(
            wand,
            int_arg(args, 0, 0).max(0) as usize,
            int_arg(args, 1, 0).max(0) as usize,
            float_arg(args, 2, 0.0) as usize,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to hough line image")
}
pub(super) fn imagick_oilpaintimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickOilPaintImage(wand, float_arg(args, 0, 0.0), 1.0) };
    bool_status_imagick(vm, wand, status, "Unable to oil paint image")
}
pub(super) fn imagick_setsamplingfactors(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 0) else {
        return throw_imagick(vm, "Can't read array", 1);
    };
    let mut factors = Vec::new();
    for (_, v) in arr.iter() {
        factors.push(crate::vm::ops::to_double(&v));
    }
    let status =
        unsafe { ffi::MagickSetSamplingFactors(wand, factors.len(), factors.as_mut_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to set sampling factors")
}
pub(super) fn imagick_spreadimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickSpreadImage(wand, 0, float_arg(args, 0, 0.0)) };
    bool_status_imagick(vm, wand, status, "Unable to spread image")
}
pub(super) fn imagick_getimagepixelcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let x = int_arg(args, 0, 0) as isize;
    let y = int_arg(args, 1, 0) as isize;
    let pw = unsafe { ffi::NewPixelWand() };
    let status = unsafe { ffi::MagickGetImagePixelColor(wand, x, y, pw) };
    if status == 0 {
        unsafe {
            ffi::DestroyPixelWand(pw);
        }
        wand_fail(vm, wand, "Unable to get image pixel color")
    } else {
        wand::new_pixel(vm, pw, false)
    }
}
pub(super) fn imagick_spreadimagewithmethod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickSpreadImage(wand, int_arg(args, 1, 0) as i32, float_arg(args, 0, 0.0))
    };
    bool_status_imagick(vm, wand, status, "Unable to spread image")
}

include!("methods_ops.rs");
include!("methods_draw.rs");
include!("methods_pixel.rs");
include!("methods_kernel.rs");
