// Imagick operations that need objects, arrays, or out-parameters.
// Included from methods.rs.

fn doubles_from_zval_array(arr: &ZArray) -> Vec<f64> {
    let mut out = Vec::new();
    for (_, v) in arr.iter() {
        out.push(crate::vm::ops::to_double(&v));
    }
    out
}

fn pixel_color_result(
    vm: &mut Vm,
    wand: *mut MagickWand,
    status: i32,
    pixel: *mut PixelWand,
    msg: &str,
) -> Zval {
    if status == 0 {
        unsafe {
            ffi::DestroyPixelWand(pixel);
        }
        wand_fail(vm, wand, msg)
    } else {
        wand::new_pixel(vm, pixel, false)
    }
}

fn new_wand_or_fail(vm: &mut Vm, wand: *mut MagickWand, out: *mut MagickWand, msg: &str) -> Zval {
    if out.is_null() {
        wand_fail(vm, wand, msg)
    } else {
        wand::new_imagick(vm, out)
    }
}

fn page_array(width: usize, height: usize, x: isize, y: isize) -> Zval {
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "width", Zval::Long(width as i64));
    ext_kit::put(&mut a, "height", Zval::Long(height as i64));
    ext_kit::put(&mut a, "x", Zval::Long(x as i64));
    ext_kit::put(&mut a, "y", Zval::Long(y as i64));
    Zval::arr(a)
}

fn named_string_map(
    vm: &mut Vm,
    wand: *mut MagickWand,
    list: *mut *mut std::ffi::c_char,
    n: usize,
    getter: unsafe extern "C" fn(*mut MagickWand, *const std::ffi::c_char) -> *mut std::ffi::c_char,
) -> Zval {
    let mut arr = ZArray::new();
    if list.is_null() {
        return Zval::arr(arr);
    }
    for i in 0..n {
        let name_ptr = unsafe { *list.add(i) };
        if name_ptr.is_null() {
            continue;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name_ptr) }
            .to_bytes()
            .to_vec();
        let value = unsafe { getter(wand, name_ptr) };
        match ffi::take_c_string(value) {
            Some(bytes) => {
                arr.set(Key::from_bytes(&name), Zval::str(ZStr::from_slice(&bytes)));
            }
            None => {
                arr.set(Key::from_bytes(&name), Zval::Null);
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(name_ptr as _);
        }
    }
    unsafe {
        ffi::MagickRelinquishMemory(list as _);
    }
    let _ = vm;
    Zval::arr(arr)
}

pub(super) fn imagick_getimageindex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_getiteratorindex(vm, args)
}
pub(super) fn imagick_setimageindex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_setiteratorindex(vm, args)
}

pub(super) fn imagick_getimagepage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut width = 0usize;
    let mut height = 0usize;
    let mut x = 0isize;
    let mut y = 0isize;
    let status = unsafe { ffi::MagickGetImagePage(wand, &mut width, &mut height, &mut x, &mut y) };
    if status == 0 {
        wand_fail(vm, wand, "Unable to get image page")
    } else {
        page_array(width, height, x, y)
    }
}
pub(super) fn imagick_getpage(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let mut width = 0usize;
    let mut height = 0usize;
    let mut x = 0isize;
    let mut y = 0isize;
    let status = unsafe { ffi::MagickGetPage(wand, &mut width, &mut height, &mut x, &mut y) };
    if status == 0 {
        wand_fail(vm, wand, "Unable to get page")
    } else {
        page_array(width, height, x, y)
    }
}

pub(super) fn imagick_getimagebackgroundcolor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let pixel = unsafe { ffi::NewPixelWand() };
    let status = unsafe { ffi::MagickGetImageBackgroundColor(wand, pixel) };
    pixel_color_result(
        vm,
        wand,
        status,
        pixel,
        "Unable to get image background color",
    )
}
pub(super) fn imagick_getbackgroundcolor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let pixel = unsafe { ffi::MagickGetBackgroundColor(wand) };
    if pixel.is_null() {
        wand_fail(vm, wand, "getBackgroundColor")
    } else {
        wand::new_pixel(vm, pixel, false)
    }
}
pub(super) fn imagick_getimagebordercolor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let pixel = unsafe { ffi::NewPixelWand() };
    let status = unsafe { ffi::MagickGetImageBorderColor(wand, pixel) };
    pixel_color_result(vm, wand, status, pixel, "Unable to get image border color")
}

pub(super) fn imagick_normalizeimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let channel = int_arg(args, 0, 134217727) as i32;
    let status = unsafe { ffi::MagickNormalizeImageChannel(wand, channel) };
    bool_status_imagick(vm, wand, status, "Unable to normalize image")
}
pub(super) fn imagick_shearimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let x = float_arg(args, 1, 0.0);
    let y = float_arg(args, 2, 0.0);
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickShearImage(wand, p, x, y) },
        "Unable to shear image",
    )
}
pub(super) fn imagick_setgravity(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickSetGravity(wand, int_arg(args, 0, 0) as i32) };
    bool_status_imagick(vm, wand, status, "Unable to set gravity")
}
pub(super) fn imagick_getsize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let mut cols = 0usize;
    let mut rows = 0usize;
    let status = unsafe { ffi::MagickGetSize(wand, &mut cols, &mut rows) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to get size");
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "columns", Zval::Long(cols as i64));
    ext_kit::put(&mut a, "rows", Zval::Long(rows as i64));
    Zval::arr(a)
}
pub(super) fn imagick_gethomeurl(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    owned_magick_string(_vm, unsafe { ffi::MagickGetHomeURL() })
}
pub(super) fn imagick_getsizeoffset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let mut offset = 0isize;
    let status = unsafe { ffi::MagickGetSizeOffset(wand, &mut offset) };
    if status == 0 {
        wand_fail(vm, wand, "Unable to get size offset")
    } else {
        Zval::Long(offset as i64)
    }
}
pub(super) fn imagick_autoorientate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    auto_orient_alias(vm, args)
}
fn auto_orient_alias(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickAutoOrientImage(wand) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable autoOrient image");
    }
    Zval::Null
}

pub(super) fn imagick_queryfontmetrics(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = arg(args, 0) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let Some(dw) = wand::draw_of_obj(&d) else {
        return throw_imagick(vm, "ImagickDraw object required", 1);
    };
    let text = str_arg(args, 1);
    let Some(c) = c_path(text.as_bytes()) else {
        return throw_imagick(vm, "Invalid font metrics text", 1);
    };
    let multiline = if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        bool_arg(vm, args, 2, false)
    } else {
        text.as_bytes().contains(&b'\n')
    };
    let mut remove_canvas = false;
    if unsafe { ffi::MagickGetNumberImages(wand) } < 1 {
        let pixel = unsafe { ffi::NewPixelWand() };
        let status = unsafe { ffi::MagickNewImage(wand, 1, 1, pixel) };
        unsafe {
            ffi::DestroyPixelWand(pixel);
        }
        if status == 0 {
            return wand_fail(vm, wand, "Unable to allocate temporary canvas");
        }
        remove_canvas = true;
    }
    let metrics = unsafe {
        if multiline {
            ffi::MagickQueryMultilineFontMetrics(wand, dw, c.as_ptr())
        } else {
            ffi::MagickQueryFontMetrics(wand, dw, c.as_ptr())
        }
    };
    if remove_canvas {
        unsafe {
            ffi::MagickRemoveImage(wand);
        }
    }
    if metrics.is_null() {
        return wand_fail(vm, wand, "Failed to query the font metrics");
    }
    let vals = unsafe { std::slice::from_raw_parts(metrics, 13) };
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "characterWidth", Zval::Double(vals[0]));
    ext_kit::put(&mut a, "characterHeight", Zval::Double(vals[1]));
    ext_kit::put(&mut a, "ascender", Zval::Double(vals[2]));
    ext_kit::put(&mut a, "descender", Zval::Double(vals[3]));
    ext_kit::put(&mut a, "textWidth", Zval::Double(vals[4]));
    ext_kit::put(&mut a, "textHeight", Zval::Double(vals[5]));
    ext_kit::put(&mut a, "maxHorizontalAdvance", Zval::Double(vals[6]));
    let mut box_ = ZArray::new();
    ext_kit::put(&mut box_, "x1", Zval::Double(vals[7]));
    ext_kit::put(&mut box_, "y1", Zval::Double(vals[8]));
    ext_kit::put(&mut box_, "x2", Zval::Double(vals[9]));
    ext_kit::put(&mut box_, "y2", Zval::Double(vals[10]));
    ext_kit::put(&mut a, "boundingBox", Zval::arr(box_));
    ext_kit::put(&mut a, "originX", Zval::Double(vals[11]));
    ext_kit::put(&mut a, "originY", Zval::Double(vals[12]));
    unsafe {
        ffi::MagickRelinquishMemory(metrics as _);
    }
    Zval::arr(a)
}

pub(super) fn imagick_floodfillpaintimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(fill) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let fuzz = float_arg(args, 1, 0.0);
    let Some(border) = pixel_from_zval(vm, &arg(args, 2)) else {
        return Zval::Null;
    };
    let x = int_arg(args, 3, 0) as isize;
    let y = int_arg(args, 4, 0) as isize;
    let invert = bool_arg(vm, args, 5, false) as i32;
    let channel = int_arg(args, 6, 134217727) as i32;
    let status = unsafe {
        ffi::MagickFloodfillPaintImageChannel(
            wand,
            channel,
            fill.wand,
            fuzz,
            border.wand,
            x,
            y,
            invert,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to floodfill paint image")
}
pub(super) fn imagick_opaquepaintimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(target) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(fill) = pixel_from_zval(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let fuzz = float_arg(args, 2, 0.0);
    let invert = bool_arg(vm, args, 3, false) as i32;
    let channel = int_arg(args, 4, 134217727) as i32;
    let status = unsafe {
        ffi::MagickOpaquePaintImageChannel(wand, channel, target.wand, fill.wand, fuzz, invert)
    };
    bool_status_imagick(vm, wand, status, "Unable to opaque paint image")
}
pub(super) fn imagick_transparentpaintimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(target) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickTransparentPaintImage(
            wand,
            target.wand,
            float_arg(args, 1, 0.0),
            float_arg(args, 2, 0.0),
            bool_arg(vm, args, 3, false) as i32,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to paint transparent image")
}

pub(super) fn imagick_addnoiseimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickAddNoiseImageChannel(
            wand,
            int_arg(args, 1, 134217727) as i32,
            int_arg(args, 0, 0) as i32,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to add image noise")
}
pub(super) fn imagick_motionblurimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickMotionBlurImageChannel(
            wand,
            int_arg(args, 3, 134217727) as i32,
            float_arg(args, 0, 0.0),
            float_arg(args, 1, 0.0),
            float_arg(args, 2, 0.0),
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to motion blur image")
}
pub(super) fn imagick_frameimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    frame_image(vm, args, 54)
}
pub(super) fn imagick_frameimagewithcomposite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    frame_image(vm, args, int_arg(args, 5, 54) as i32)
}
fn frame_image(vm: &mut Vm, args: &mut CallArgs, composite: i32) -> Zval {
    let w = int_arg(args, 1, 0).max(0) as usize;
    let h = int_arg(args, 2, 0).max(0) as usize;
    let inner = int_arg(args, 3, 0) as isize;
    let outer = int_arg(args, 4, 0) as isize;
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickFrameImage(wand, p, w, h, inner, outer, composite) },
        "Unable to frame image",
    )
}
pub(super) fn imagick_tintimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(tint) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(opacity) = pixel_from_zval(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickTintImage(wand, tint.wand, opacity.wand) };
    bool_status_imagick(vm, wand, status, "Unable to tint image")
}
pub(super) fn imagick_setimagebordercolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickSetImageBorderColor(wand, p) },
        "Unable to set image border color",
    )
}
pub(super) fn imagick_setimagemattecolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickSetImageMatteColor(wand, p) },
        "Unable to set image matte color",
    )
}
pub(super) fn imagick_blackthresholdimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickBlackThresholdImage(wand, p) },
        "Unable to black threshold image",
    )
}
pub(super) fn imagick_whitethresholdimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickWhiteThresholdImage(wand, p) },
        "Unable to white threshold image",
    )
}
pub(super) fn imagick_setimagepixelcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(pixel) = pixel_from_zval(vm, &arg(args, 2)) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickSetImagePixelColor(
            wand,
            int_arg(args, 0, 0) as isize,
            int_arg(args, 1, 0) as isize,
            pixel.wand,
        )
    };
    if status == 0 {
        wand_fail(vm, wand, "Unable to set image pixel color")
    } else {
        Zval::Null
    }
}

fn mean_pair(
    vm: &mut Vm,
    wand: *mut MagickWand,
    status: i32,
    a: f64,
    b: f64,
    kb: &str,
    msg: &str,
) -> Zval {
    if status == 0 {
        return wand_fail(vm, wand, msg);
    }
    let mut arr = ZArray::new();
    ext_kit::put(&mut arr, "mean", Zval::Double(a));
    ext_kit::put(&mut arr, kb, Zval::Double(b));
    Zval::arr(arr)
}
pub(super) fn imagick_getimagemean(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut mean = 0.0;
    let mut sd = 0.0;
    let status = unsafe { ffi::MagickGetImageMean(wand, &mut mean, &mut sd) };
    mean_pair(
        vm,
        wand,
        status,
        mean,
        sd,
        "standard_deviation",
        "Unable to getImageMean",
    )
}
pub(super) fn imagick_getimagerange(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut min = 0.0;
    let mut max = 0.0;
    let status = unsafe { ffi::MagickGetImageRange(wand, &mut min, &mut max) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to getImageRange");
    }
    let mut arr = ZArray::new();
    ext_kit::put(&mut arr, "minima", Zval::Double(min));
    ext_kit::put(&mut arr, "maxima", Zval::Double(max));
    Zval::arr(arr)
}
pub(super) fn imagick_getimagekurtosis(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut k = 0.0;
    let mut s = 0.0;
    let status = unsafe { ffi::MagickGetImageKurtosis(wand, &mut k, &mut s) };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to getImageKurtosis");
    }
    let mut arr = ZArray::new();
    ext_kit::put(&mut arr, "kurtosis", Zval::Double(k));
    ext_kit::put(&mut arr, "skewness", Zval::Double(s));
    Zval::arr(arr)
}
pub(super) fn imagick_getimagechannelmean(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut mean = 0.0;
    let mut sd = 0.0;
    let status = unsafe {
        ffi::MagickGetImageChannelMean(wand, int_arg(args, 0, 0) as i32, &mut mean, &mut sd)
    };
    mean_pair(
        vm,
        wand,
        status,
        mean,
        sd,
        "standardDeviation",
        "Unable to get image channel mean",
    )
}
pub(super) fn imagick_getimagechannelrange(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut min = 0.0;
    let mut max = 0.0;
    let status = unsafe {
        ffi::MagickGetImageChannelRange(wand, int_arg(args, 0, 0) as i32, &mut min, &mut max)
    };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to get channel range");
    }
    let mut arr = ZArray::new();
    ext_kit::put(&mut arr, "minima", Zval::Double(min));
    ext_kit::put(&mut arr, "maxima", Zval::Double(max));
    Zval::arr(arr)
}
pub(super) fn imagick_getimagechannelkurtosis(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut k = 0.0;
    let mut s = 0.0;
    let status = unsafe {
        ffi::MagickGetImageChannelKurtosis(wand, int_arg(args, 0, 134217727) as i32, &mut k, &mut s)
    };
    if status == 0 {
        return wand_fail(vm, wand, "Unable to get image channel kurtosis");
    }
    let mut arr = ZArray::new();
    ext_kit::put(&mut arr, "kurtosis", Zval::Double(k));
    ext_kit::put(&mut arr, "skewness", Zval::Double(s));
    Zval::arr(arr)
}

pub(super) fn imagick_smushimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe {
        ffi::MagickSmushImages(
            wand,
            bool_arg(vm, args, 0, false) as i32,
            int_arg(args, 1, 0) as isize,
        )
    };
    new_wand_or_fail(vm, wand, out, "Unable to smush images")
}
pub(super) fn imagick_combineimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe { ffi::MagickCombineImages(wand, int_arg(args, 0, 0) as i32) };
    new_wand_or_fail(vm, wand, out, "Combine images failed")
}
pub(super) fn imagick_evaluateimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetIteratorIndex(wand, 0);
    }
    let out = unsafe { ffi::MagickEvaluateImages(wand, int_arg(args, 0, 0) as i32) };
    new_wand_or_fail(vm, wand, out, "Unable to evaluate images")
}
pub(super) fn imagick_getimageregion(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe {
        ffi::MagickGetImageRegion(
            wand,
            int_arg(args, 0, 0).max(0) as usize,
            int_arg(args, 1, 0).max(0) as usize,
            int_arg(args, 2, 0) as isize,
            int_arg(args, 3, 0) as isize,
        )
    };
    new_wand_or_fail(vm, wand, out, "Get image region failed")
}
pub(super) fn imagick_previewimages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe { ffi::MagickPreviewImages(wand, int_arg(args, 0, 0) as i32) };
    new_wand_or_fail(vm, wand, out, "Preview images failed")
}
pub(super) fn imagick_channelfximage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let expr = str_arg(args, 0);
    let Some(c) = c_path(expr.as_bytes()) else {
        return throw_imagick(vm, "Invalid channelFx expression", 1);
    };
    let out = unsafe { ffi::MagickChannelFxImage(wand, c.as_ptr()) };
    new_wand_or_fail(vm, wand, out, "channelFxImage failed")
}
pub(super) fn imagick_compleximages(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetIteratorIndex(wand, 0);
    }
    let out = unsafe { ffi::MagickComplexImages(wand, int_arg(args, 0, 0) as i32) };
    new_wand_or_fail(vm, wand, out, "complexImages failed")
}
pub(super) fn imagick_getimagemask(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let out = unsafe { ffi::MagickGetImageMask(wand, int_arg(args, 0, 0) as i32) };
    if out.is_null() {
        Zval::Null
    } else {
        wand::new_imagick(vm, out)
    }
}

pub(super) fn imagick_getimageartifacts(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_image_artifacts(wand, c.as_ptr(), &mut n) };
    named_string_map(vm, wand, list, n, ffi::MagickGetImageArtifact)
}
pub(super) fn imagick_getoptions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let pattern = if has_arg(args, 0) {
        str_arg(args, 0)
    } else {
        ZStr::from_slice(b"*")
    };
    let Some(c) = c_path(pattern.as_bytes()) else {
        return Zval::arr(ZArray::new());
    };
    let mut n = 0usize;
    let list = unsafe { ffi::phprs_wand_options(wand, c.as_ptr(), &mut n) };
    named_string_map(vm, wand, list, n, ffi::MagickGetOption)
}
pub(super) fn imagick_getsamplingfactors(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, false) else {
        return Zval::Null;
    };
    let mut n = 0usize;
    let ptr = unsafe { ffi::MagickGetSamplingFactors(wand, &mut n) };
    let mut arr = ZArray::new();
    if !ptr.is_null() {
        for i in 0..n {
            arr.push(Zval::Double(unsafe { *ptr.add(i) }));
        }
        unsafe {
            ffi::MagickRelinquishMemory(ptr as _);
        }
    }
    Zval::arr(arr)
}

pub(super) fn imagick_colormatriximage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 0) else {
        return throw_imagick(vm, "Unable to read color matrix array", 1);
    };
    let colors = doubles_from_zval_array(&arr);
    let order = match colors.len() {
        25 => 5usize,
        36 => 6usize,
        _ => return throw_imagick(vm, "Color matrix array must be 5x5 or 6x6", 1),
    };
    let kernel = unsafe {
        ffi::phprs_kernel_from_values(colors.as_ptr(), order, order, order / 2, order / 2)
    };
    if kernel.is_null() {
        return throw_imagick(vm, "Unable to read color matrix array", 1);
    }
    let status = unsafe { ffi::MagickColorMatrixImage(wand, kernel) };
    unsafe {
        ffi::phprs_destroy_kernel(kernel);
    }
    bool_status_imagick(vm, wand, status, "Unable to colormatriximage")
}
pub(super) fn imagick_compositeimagegravity(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(src) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickCompositeImageGravity(
            wand,
            src,
            int_arg(args, 1, 0) as i32,
            int_arg(args, 2, 0) as i32,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to compositeImageGravity")
}
pub(super) fn imagick_distortimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 1) else {
        return throw_imagick(vm, "Can't read argument array", 1);
    };
    let mut arguments = doubles_from_zval_array(&arr);
    let status = unsafe {
        ffi::MagickDistortImage(
            wand,
            int_arg(args, 0, 0) as i32,
            arguments.len(),
            arguments.as_mut_ptr(),
            bool_arg(vm, args, 2, false) as i32,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to distort the image")
}
pub(super) fn imagick_importimagepixels(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let x = int_arg(args, 0, 0);
    let y = int_arg(args, 1, 0);
    let width = int_arg(args, 2, 0);
    let height = int_arg(args, 3, 0);
    if x < 0 || y < 0 {
        return throw_imagick(vm, "The coordinates must be non-negative", 1);
    }
    if width <= 0 || height <= 0 {
        return throw_imagick(vm, "The width and height must be greater than zero", 1);
    }
    let map = str_arg(args, 4);
    let storage = int_arg(args, 5, 0);
    let Some(arr) = array_arg(args, 6) else {
        return throw_imagick(vm, "The map must contain only numeric values", 1);
    };
    let expected = (width * height) as usize * map.as_bytes().len();
    if arr.iter().count() != expected {
        return throw_imagick(
            vm,
            &format!(
                "The map contains incorrect number of elements. Expected {expected}, array has {}",
                arr.iter().count()
            ),
            1,
        );
    }
    let Some(c) = c_path(map.as_bytes()) else {
        return throw_imagick(vm, "The map contains disallowed characters", 1);
    };
    let status = match storage {
        1 => {
            let mut bytes = Vec::new();
            for (_, v) in arr.iter() {
                bytes.push(crate::vm::ops::to_long(&v) as u8);
            }
            unsafe {
                ffi::phprs_import_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    1,
                    bytes.as_ptr() as *const _,
                )
            }
        }
        7 => {
            let mut values: Vec<u16> = arr
                .iter()
                .map(|(_, v)| crate::vm::ops::to_long(&v) as u16)
                .collect();
            unsafe {
                ffi::phprs_import_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    7,
                    values.as_mut_ptr() as *const _,
                )
            }
        }
        4..=6 => {
            let mut values: Vec<u32> = arr
                .iter()
                .map(|(_, v)| crate::vm::ops::to_long(&v) as u32)
                .collect();
            unsafe {
                ffi::phprs_import_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    storage as i32,
                    values.as_mut_ptr() as *const _,
                )
            }
        }
        3 => {
            let mut values: Vec<f32> = arr
                .iter()
                .map(|(_, v)| crate::vm::ops::to_double(&v) as f32)
                .collect();
            unsafe {
                ffi::phprs_import_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    3,
                    values.as_mut_ptr() as *const _,
                )
            }
        }
        _ => {
            let mut values = doubles_from_zval_array(&arr);
            unsafe {
                ffi::phprs_import_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    2,
                    values.as_mut_ptr() as *const _,
                )
            }
        }
    };
    bool_status_imagick(vm, wand, status, "Unable to import image pixels")
}
pub(super) fn imagick_inversefouriertransformimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(comp) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickInverseFourierTransformImage(wand, comp, bool_arg(vm, args, 1, false) as i32)
    };
    bool_status_imagick(
        vm,
        wand,
        status,
        "Unable to inversefouriertransformimage image",
    )
}
pub(super) fn imagick_setimagemask(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(mask) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    unsafe {
        ffi::MagickSetImageMask(wand, int_arg(args, 1, 0) as i32, mask);
    }
    Zval::Null
}

pub(super) fn imagick_separateimagechannel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickSeparateImage(wand, int_arg(args, 0, 0) as i32) };
    bool_status_imagick(vm, wand, status, "Unable to separate image channel")
}
pub(super) fn imagick_getimagecolormapcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let pixel = unsafe { ffi::NewPixelWand() };
    let status = unsafe {
        ffi::MagickGetImageColormapColor(wand, int_arg(args, 0, 0).max(0) as usize, pixel)
    };
    pixel_color_result(
        vm,
        wand,
        status,
        pixel,
        "Unable to get image colormap color",
    )
}
pub(super) fn imagick_setimagecolormapcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(pixel) = pixel_from_zval(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickSetImageColormapColor(wand, int_arg(args, 0, 0).max(0) as usize, pixel.wand)
    };
    bool_status_imagick(vm, wand, status, "Unable to set image color map color")
}

fn primary_xyz(
    vm: &mut Vm,
    getter: unsafe extern "C" fn(*mut MagickWand, *mut f64, *mut f64, *mut f64) -> i32,
    msg: &str,
) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut x = 0.0;
    let mut y = 0.0;
    let mut z = 0.0;
    let status = unsafe { getter(wand, &mut x, &mut y, &mut z) };
    if status == 0 {
        return wand_fail(vm, wand, msg);
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "x", Zval::Double(x));
    ext_kit::put(&mut a, "y", Zval::Double(y));
    ext_kit::put(&mut a, "z", Zval::Double(z));
    Zval::arr(a)
}
pub(super) fn imagick_getimageblueprimary(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    primary_xyz(
        vm,
        ffi::MagickGetImageBluePrimary,
        "Unable to get image blue primary",
    )
}
pub(super) fn imagick_getimageredprimary(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    primary_xyz(
        vm,
        ffi::MagickGetImageRedPrimary,
        "Unable to get image red primary",
    )
}
pub(super) fn imagick_getimagegreenprimary(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    primary_xyz(
        vm,
        ffi::MagickGetImageGreenPrimary,
        "Unable to get image green primary",
    )
}
pub(super) fn imagick_getimagewhitepoint(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    primary_xyz(
        vm,
        ffi::MagickGetImageWhitePoint,
        "Unable to get image white point",
    )
}
pub(super) fn imagick_getimagerenderingintent(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::MagickGetImageRenderingIntent(wand) } as i64)
}
pub(super) fn imagick_getimagedistortion(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let mut distortion = 0.0;
    let status = unsafe {
        ffi::MagickGetImageDistortion(wand, other, int_arg(args, 1, 0) as i32, &mut distortion)
    };
    if status == 0 {
        wand_fail(vm, wand, "Unable to get image distortion")
    } else {
        Zval::Double(distortion)
    }
}
pub(super) fn imagick_getimagechanneldistortion(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let mut distortion = 0.0;
    let status = unsafe {
        ffi::MagickGetImageChannelDistortion(
            wand,
            other,
            int_arg(args, 1, 0) as i32,
            int_arg(args, 2, 0) as i32,
            &mut distortion,
        )
    };
    if status == 0 {
        wand_fail(vm, wand, "Unable to get image channel distortion")
    } else {
        Zval::Double(distortion)
    }
}
pub(super) fn imagick_colorthresholdimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(start) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(stop) = pixel_from_zval(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::MagickColorThresholdImage(wand, start.wand, stop.wand) };
    bool_status_imagick(vm, wand, status, "Unable to colorThresholdImage")
}
pub(super) fn imagick_levelimagecolors(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(black) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(white) = pixel_from_zval(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let status = unsafe {
        ffi::MagickLevelImageColors(
            wand,
            black.wand,
            white.wand,
            bool_arg(vm, args, 2, false) as i32,
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to levelImageColors")
}
pub(super) fn imagick_polynomialimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 0) else {
        return throw_imagick(vm, "Terms must be an array", 1);
    };
    let mut terms = doubles_from_zval_array(&arr);
    unsafe {
        ffi::MagickSetIteratorIndex(wand, 0);
    }
    let status = unsafe { ffi::MagickPolynomialImage(wand, terms.len(), terms.as_mut_ptr()) };
    bool_status_imagick(vm, wand, status, "Unable to polynomialImage")
}
pub(super) fn imagick_clippathimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let path = str_arg(args, 0);
    let Some(c) = c_path(path.as_bytes()) else {
        return throw_imagick(vm, "Invalid clip path", 1);
    };
    let status =
        unsafe { ffi::MagickClipImagePath(wand, c.as_ptr(), bool_arg(vm, args, 1, false) as i32) };
    bool_status_imagick(vm, wand, status, "Unable to clip path image")
}
pub(super) fn imagick_clipimagepath(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagick_clippathimage(vm, args)
}

pub(super) fn imagick_calculatecrop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ow = int_arg(args, 0, 0);
    let oh = int_arg(args, 1, 0);
    let dw = int_arg(args, 2, 0);
    let dh = int_arg(args, 3, 0);
    let legacy = bool_arg(vm, args, 4, false);
    if ow <= 0 || oh <= 0 || dw <= 0 || dh <= 0 {
        return throw_imagick(vm, "All values must be above zero.", 1);
    }
    let rx = dw as f64 / ow as f64;
    let ry = dh as f64 / oh as f64;
    let (nw, nh) = if rx > ry {
        let nh = if legacy {
            (rx * oh as f64) as i64
        } else {
            im_round(rx * oh as f64)
        };
        (dw, nh)
    } else {
        let nw = if legacy {
            (ry * ow as f64) as i64
        } else {
            im_round(ry * ow as f64)
        };
        (nw, dh)
    };
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "width", Zval::Long(nw));
    ext_kit::put(&mut a, "height", Zval::Long(nh));
    ext_kit::put(&mut a, "offset_x", Zval::Long((nw - dw) / 2));
    ext_kit::put(&mut a, "offset_y", Zval::Long((nh - dh) / 2));
    Zval::arr(a)
}
pub(super) fn imagick_compareimagechannels(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let mut distortion = 0.0;
    let out = unsafe {
        ffi::MagickCompareImageChannels(
            wand,
            other,
            int_arg(args, 1, 0) as i32,
            int_arg(args, 2, 0) as i32,
            &mut distortion,
        )
    };
    if out.is_null() {
        return wand_fail(vm, wand, "Compare image channels failed");
    }
    let mut arr = ZArray::new();
    arr.push(wand::new_imagick(vm, out));
    arr.push(Zval::Double(distortion));
    Zval::arr(arr)
}
pub(super) fn imagick_sparsecolorimage(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 1) else {
        return throw_imagick(vm, "The map must contain only numeric values", 1);
    };
    let mut values = doubles_from_zval_array(&arr);
    let status = unsafe {
        ffi::MagickSparseColorImageChannel(
            wand,
            int_arg(args, 2, 134217727) as i32,
            int_arg(args, 0, 0) as i32,
            values.len(),
            values.as_mut_ptr(),
        )
    };
    bool_status_imagick(vm, wand, status, "Unable to sparse color image")
}
pub(super) fn imagick_exportimagepixels(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let x = int_arg(args, 0, 0);
    let y = int_arg(args, 1, 0);
    let width = int_arg(args, 2, 0);
    let height = int_arg(args, 3, 0);
    if x < 0 || y < 0 {
        return throw_imagick(vm, "The coordinates must be non-negative", 1);
    }
    if width <= 0 || height <= 0 {
        return throw_imagick(vm, "The width and height must be greater than zero", 1);
    }
    let map = str_arg(args, 4);
    let storage = int_arg(args, 5, 0);
    let Some(c) = c_path(map.as_bytes()) else {
        return throw_imagick(vm, "The map contains disallowed characters", 1);
    };
    if !map.as_bytes().iter().all(|b| {
        matches!(
            b.to_ascii_uppercase(),
            b'R' | b'G' | b'B' | b'A' | b'O' | b'C' | b'Y' | b'M' | b'K' | b'I' | b'P'
        )
    }) {
        return throw_imagick(vm, "The map contains disallowed characters", 1);
    }
    let n = (width * height) as usize * map.as_bytes().len();
    let mut out = ZArray::new();
    let spec = |storage| PixelExport {
        wand,
        x,
        y,
        width,
        height,
        map: &c,
        storage,
        n,
    };
    let status = match storage {
        1 => export_ints(spec(1), &mut out, |v: u8| v as i64),
        7 => export_ints(spec(7), &mut out, |v: u16| v as i64),
        4 | 5 => export_ints(spec(storage as i32), &mut out, |v: u32| v as i64),
        6 if ffi::hdri_enabled() => {
            let mut buf = vec![0f32; n];
            let status = unsafe {
                ffi::phprs_export_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    6,
                    buf.as_mut_ptr() as *mut _,
                )
            };
            if status != 0 {
                for v in buf {
                    out.push(Zval::Double(v as f64));
                }
            }
            status
        }
        6 => export_ints(spec(6), &mut out, |v: u16| v as i64),
        3 => {
            let mut buf = vec![0f32; n];
            let status = unsafe {
                ffi::phprs_export_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    3,
                    buf.as_mut_ptr() as *mut _,
                )
            };
            if status != 0 {
                for v in buf {
                    out.push(Zval::Double(v as f64));
                }
            }
            status
        }
        _ => {
            let mut buf = vec![0f64; n];
            let status = unsafe {
                ffi::phprs_export_pixels(
                    wand,
                    x as isize,
                    y as isize,
                    width as usize,
                    height as usize,
                    c.as_ptr(),
                    2,
                    buf.as_mut_ptr() as *mut _,
                )
            };
            if status != 0 {
                for v in buf {
                    out.push(Zval::Double(v));
                }
            }
            status
        }
    };
    if status == 0 {
        wand_fail(vm, wand, "Unable to export image pixels")
    } else {
        Zval::arr(out)
    }
}

struct PixelExport<'a> {
    wand: *mut MagickWand,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    map: &'a CString,
    storage: i32,
    n: usize,
}

fn export_ints<T: Copy + Default>(
    spec: PixelExport<'_>,
    out: &mut ZArray,
    to_long: impl Fn(T) -> i64,
) -> i32 {
    let mut buf = vec![T::default(); spec.n];
    let status = unsafe {
        ffi::phprs_export_pixels(
            spec.wand,
            spec.x as isize,
            spec.y as isize,
            spec.width as usize,
            spec.height as usize,
            spec.map.as_ptr(),
            spec.storage,
            buf.as_mut_ptr() as *mut _,
        )
    };
    if status != 0 {
        for v in buf {
            out.push(Zval::Long(to_long(v)));
        }
    }
    status
}
pub(super) fn imagick_getimagechannelstatistics(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let mut out = ZArray::new();
    for i in 0..9u64 {
        let mut mean = 0.0;
        let mut minima = 0.0;
        let mut maxima = 0.0;
        let mut sd = 0.0;
        let mut depth = 0u64;
        let ok = unsafe {
            ffi::phprs_image_statistic(
                wand,
                i,
                &mut mean,
                &mut minima,
                &mut maxima,
                &mut sd,
                &mut depth,
            )
        };
        if ok == 0 {
            return wand_fail(vm, wand, "Unable to get image channel statistics");
        }
        let mut row = ZArray::new();
        ext_kit::put(&mut row, "mean", Zval::Double(mean));
        ext_kit::put(&mut row, "minima", Zval::Double(minima));
        ext_kit::put(&mut row, "maxima", Zval::Double(maxima));
        ext_kit::put(&mut row, "standardDeviation", Zval::Double(sd));
        ext_kit::put(&mut row, "depth", Zval::Long(depth as i64));
        out.push(Zval::arr(row));
    }
    Zval::arr(out)
}
pub(super) fn imagick_borderimagewithcomposite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = int_arg(args, 1, 0).max(0) as usize;
    let h = int_arg(args, 2, 0).max(0) as usize;
    let composite = int_arg(args, 3, 0) as i32;
    color_method(
        vm,
        args,
        0,
        |wand, p| unsafe { ffi::MagickBorderImage(wand, p, w, h, composite) },
        "Unable to border image",
    )
}
pub(super) fn imagick_getimagechanneldistortions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::imagick_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = other_wand(vm, args, 0) else {
        return Zval::Null;
    };
    let ptr = unsafe { ffi::MagickGetImageDistortions(wand, other, int_arg(args, 1, 0) as i32) };
    if ptr.is_null() {
        return wand_fail(vm, wand, "Unable to get image channel distortions");
    }
    let v = unsafe { *ptr };
    unsafe {
        ffi::MagickRelinquishMemory(ptr as _);
    }
    let _ = int_arg(args, 2, 134217727);
    Zval::Double(v)
}
