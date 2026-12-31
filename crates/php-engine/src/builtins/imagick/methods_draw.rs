// ImagickDraw methods. Included from methods.rs.

pub(super) fn imagickdraw_annotation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let text = str_arg(args, 2);
    let Some(c) = c_path(text.as_bytes()) else {
        return Zval::Bool(false);
    };
    unsafe {
        ffi::DrawAnnotation(
            wand,
            float_arg(args, 0, 0.0),
            float_arg(args, 1, 0.0),
            c.as_ptr() as *const u8,
        );
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_setfillalpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::DrawSetFillOpacity(wand, float_arg(args, 0, 1.0));
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_setstrokealpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::DrawSetStrokeOpacity(wand, float_arg(args, 0, 1.0));
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_setresolution(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let ok = this.native::<wand::DrawData, _>(|d| unsafe {
        ffi::phprs_draw_set_resolution(
            &mut d.wand,
            float_arg(args, 0, 0.0),
            float_arg(args, 1, 0.0),
        )
    });
    if ok == Some(1) {
        Zval::Bool(true)
    } else {
        throw_class(vm, "ImagickDrawException", "Failed to SetDensity", 2)
    }
}

pub(super) fn imagickdraw___construct(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}
pub(super) fn imagickdraw_clone(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let cloned = unsafe { ffi::CloneDrawingWand(wand) };
    let Some(ce) = vm.find_class(b"ImagickDraw") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() =
        crate::object::Extra::Native(Box::new(super::wand::DrawData { wand: cloned }));
    Zval::Obj(obj)
}
pub(super) fn imagickdraw_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    unsafe {
        ffi::ClearDrawingWand(wand);
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_destroy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagickdraw_clear(vm, args)
}

fn draw_set_color(
    vm: &mut Vm,
    args: &mut CallArgs,
    set: unsafe extern "C" fn(*mut ffi::DrawingWand, *mut PixelWand),
) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(pixel) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    unsafe {
        set(wand, pixel.wand);
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_setfillcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    draw_set_color(vm, args, ffi::DrawSetFillColor)
}
pub(super) fn imagickdraw_setstrokecolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    draw_set_color(vm, args, ffi::DrawSetStrokeColor)
}
pub(super) fn imagickdraw_settextundercolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    draw_set_color(vm, args, ffi::DrawSetTextUnderColor)
}
fn pixel_from_draw(
    vm: &mut Vm,
    get: unsafe extern "C" fn(*mut ffi::DrawingWand, *mut PixelWand),
) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let pw = unsafe { ffi::NewPixelWand() };
    unsafe {
        get(wand, pw);
    }
    wand::new_pixel(vm, pw, false)
}
pub(super) fn imagickdraw_getfillcolor(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    pixel_from_draw(vm, ffi::DrawGetFillColor)
}
pub(super) fn imagickdraw_getstrokecolor(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    pixel_from_draw(vm, ffi::DrawGetStrokeColor)
}
pub(super) fn imagickdraw_gettextundercolor(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    pixel_from_draw(vm, ffi::DrawGetTextUnderColor)
}
pub(super) fn imagickdraw_setfont(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let font = str_arg(args, 0);
    if (font.as_bytes().contains(&b'/') || font.as_bytes().contains(&b'\\'))
        && let Err(e) = super::methods::check_draw_font_path(vm, font.as_bytes())
    {
        return e;
    }
    let Some(c) = c_path(font.as_bytes()) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::DrawSetFont(wand, c.as_ptr()) } != 0)
}
pub(super) fn imagickdraw_getfont(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    owned_magick_string(vm, unsafe { ffi::DrawGetFont(wand) })
}
pub(super) fn imagickdraw_setfillpatternurl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let url = str_arg(args, 0);
    let Some(c) = CString::new(url.as_bytes()).ok() else {
        return throw_class(vm, "ImagickDrawException", "Invalid pattern URL", 2);
    };
    let status = unsafe { ffi::DrawSetFillPatternURL(wand, c.as_ptr()) };
    bool_status_draw(vm, wand, status, "Unable to set fill pattern URL")
}
pub(super) fn imagickdraw_setstrokepatternurl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let url = str_arg(args, 0);
    let Some(c) = CString::new(url.as_bytes()).ok() else {
        return throw_class(vm, "ImagickDrawException", "Invalid pattern URL", 2);
    };
    let status = unsafe { ffi::DrawSetStrokePatternURL(wand, c.as_ptr()) };
    bool_status_draw(vm, wand, status, "Unable to set stroke pattern URL")
}
pub(super) fn imagickdraw_pushpattern(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let id = str_arg(args, 0);
    let Some(c) = CString::new(id.as_bytes()).ok() else {
        return Zval::Bool(false);
    };
    unsafe {
        ffi::DrawPushPattern(
            wand,
            c.as_ptr(),
            float_arg(args, 1, 0.0),
            float_arg(args, 2, 0.0),
            float_arg(args, 3, 0.0),
            float_arg(args, 4, 0.0),
        );
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_composite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Zval::Obj(o) = arg(args, 5) else {
        return throw_class(vm, "ImagickDrawException", "Imagick object required", 2);
    };
    let Some(src) = wand::wand_of_obj(&o) else {
        return throw_class(vm, "ImagickDrawException", "Imagick object required", 2);
    };
    let status = unsafe {
        ffi::DrawComposite(
            wand,
            int_arg(args, 0, 0) as i32,
            float_arg(args, 1, 0.0),
            float_arg(args, 2, 0.0),
            float_arg(args, 3, 0.0),
            float_arg(args, 4, 0.0),
            src,
        )
    };
    bool_status_draw(vm, wand, status, "Compositing image failed")
}
pub(super) fn imagickdraw_affine(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 0) else {
        return throw_class(
            vm,
            "ImagickDrawException",
            "AffineMatrix must contain keys: sx, rx, ry, sy, tx and ty",
            2,
        );
    };
    let keys = [b"sx".as_slice(), b"rx", b"ry", b"sy", b"tx", b"ty"];
    let mut vals = [0.0f64; 6];
    for (i, key) in keys.iter().enumerate() {
        let Some(v) = arr.get_str(key) else {
            return throw_class(
                vm,
                "ImagickDrawException",
                "AffineMatrix must contain keys: sx, rx, ry, sy, tx and ty",
                2,
            );
        };
        vals[i] = crate::vm::ops::to_double(&v);
    }
    unsafe {
        ffi::phprs_draw_affine(wand, vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]);
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_getcliprule(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::DrawGetClipRule(wand) } as i64)
}
pub(super) fn imagickdraw_getfillrule(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::DrawGetFillRule(wand) } as i64)
}
pub(super) fn imagickdraw_setstrokedasharray(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(arr) = array_arg(args, 0) else {
        unsafe {
            ffi::DrawSetStrokeDashArray(wand, 0, std::ptr::null_mut());
        }
        return Zval::Bool(true);
    };
    let mut vals = Vec::new();
    for (_, v) in arr.iter() {
        vals.push(crate::vm::ops::to_double(&v));
    }
    unsafe {
        ffi::DrawSetStrokeDashArray(wand, vals.len(), vals.as_ptr() as *mut f64);
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_getstrokedasharray(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let mut n = 0usize;
    let ptr = unsafe { ffi::DrawGetStrokeDashArray(wand, &mut n) };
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

fn coord_points(vm: &mut Vm, args: &mut CallArgs) -> Option<Vec<ffi::PointInfo>> {
    let Some(arr) = array_arg(args, 0) else {
        throw_class(
            vm,
            "ImagickDrawException",
            "Coordinates must be an array",
            2,
        );
        return None;
    };
    let mut pts = Vec::new();
    for (_, v) in arr.iter() {
        let v = v.deref();
        let Zval::Arr(p) = v else {
            throw_class(
                vm,
                "ImagickDrawException",
                "Unable to read coordinate array",
                2,
            );
            return None;
        };
        if p.len() != 2 {
            throw_class(
                vm,
                "ImagickDrawException",
                "Unable to read coordinate array",
                2,
            );
            return None;
        }
        let Some(x) = p.get_str(b"x") else {
            throw_class(
                vm,
                "ImagickDrawException",
                "Unable to read coordinate array",
                2,
            );
            return None;
        };
        let Some(y) = p.get_str(b"y") else {
            throw_class(
                vm,
                "ImagickDrawException",
                "Unable to read coordinate array",
                2,
            );
            return None;
        };
        pts.push(ffi::PointInfo {
            x: crate::vm::ops::to_double(&x.deref()),
            y: crate::vm::ops::to_double(&y.deref()),
        });
    }
    if pts.is_empty() {
        throw_class(
            vm,
            "ImagickDrawException",
            "Unable to read coordinate array",
            2,
        );
        return None;
    }
    Some(pts)
}

fn draw_points(vm: &mut Vm, args: &mut CallArgs, poly: bool) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(pts) = coord_points(vm, args) else {
        return Zval::Null;
    };
    unsafe {
        if poly {
            ffi::DrawPolygon(wand, pts.len(), pts.as_ptr() as *mut ffi::PointInfo);
        } else {
            ffi::DrawPolyline(wand, pts.len(), pts.as_ptr() as *mut ffi::PointInfo);
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagickdraw_polygon(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    draw_points(vm, args, true)
}
pub(super) fn imagickdraw_polyline(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    draw_points(vm, args, false)
}
pub(super) fn imagickdraw_bezier(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(pts) = coord_points(vm, args) else {
        return Zval::Null;
    };
    unsafe {
        ffi::DrawBezier(wand, pts.len(), pts.as_ptr() as *mut ffi::PointInfo);
    }
    Zval::Bool(true)
}

macro_rules! draw_void {
    ($name:ident, $call:expr) => {
        pub(super) fn $name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
            let Some(wand) = wand::draw_wand(vm, false) else {
                return Zval::Null;
            };
            $call(wand, args);
            Zval::Bool(true)
        }
    };
}
draw_void!(imagickdraw_pathcurvetoabs, |w, a: &mut CallArgs| unsafe {
    ffi::DrawPathCurveToAbsolute(
        w,
        float_arg(a, 0, 0.0),
        float_arg(a, 1, 0.0),
        float_arg(a, 2, 0.0),
        float_arg(a, 3, 0.0),
        float_arg(a, 4, 0.0),
        float_arg(a, 5, 0.0),
    );
});
draw_void!(imagickdraw_pathcurvetorel, |w, a: &mut CallArgs| unsafe {
    ffi::DrawPathCurveToRelative(
        w,
        float_arg(a, 0, 0.0),
        float_arg(a, 1, 0.0),
        float_arg(a, 2, 0.0),
        float_arg(a, 3, 0.0),
        float_arg(a, 4, 0.0),
        float_arg(a, 5, 0.0),
    );
});
draw_void!(
    imagickdraw_pathcurvetoquadraticbezierabsolute,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToQuadraticBezierAbsolute(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
            float_arg(a, 2, 0.0),
            float_arg(a, 3, 0.0),
        );
    }
);
draw_void!(
    imagickdraw_pathcurvetoquadraticbezierrelative,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToQuadraticBezierRelative(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
            float_arg(a, 2, 0.0),
            float_arg(a, 3, 0.0),
        );
    }
);
draw_void!(
    imagickdraw_pathcurvetoquadraticbeziersmoothabsolute,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToQuadraticBezierSmoothAbsolute(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
        );
    }
);
draw_void!(
    imagickdraw_pathcurvetoquadraticbeziersmoothrelative,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToQuadraticBezierSmoothRelative(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
        );
    }
);
draw_void!(
    imagickdraw_pathcurvetosmoothabsolute,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToSmoothAbsolute(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
            float_arg(a, 2, 0.0),
            float_arg(a, 3, 0.0),
        );
    }
);
draw_void!(
    imagickdraw_pathcurvetosmoothrelative,
    |w, a: &mut CallArgs| unsafe {
        ffi::DrawPathCurveToSmoothRelative(
            w,
            float_arg(a, 0, 0.0),
            float_arg(a, 1, 0.0),
            float_arg(a, 2, 0.0),
            float_arg(a, 3, 0.0),
        );
    }
);

fn draw_string_or_false(_vm: &mut Vm, ptr: *mut std::ffi::c_char) -> Zval {
    match ffi::take_c_string(ptr) {
        Some(b) => Zval::str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
pub(super) fn imagickdraw_gettextencoding(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    draw_string_or_false(vm, unsafe { ffi::DrawGetTextEncoding(wand) })
}
pub(super) fn imagickdraw_getclippath(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    draw_string_or_false(vm, unsafe { ffi::DrawGetClipPath(wand) })
}
pub(super) fn imagickdraw_getclipunits(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::DrawGetClipUnits(wand) } as i64)
}
pub(super) fn imagickdraw_getstrokelinecap(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::DrawGetStrokeLineCap(wand) } as i64)
}
pub(super) fn imagickdraw_getstrokelinejoin(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::DrawGetStrokeLineJoin(wand) } as i64)
}
pub(super) fn imagickdraw_pop(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::PopDrawingWand(wand) };
    methods_draw_status(
        vm,
        wand,
        status,
        "Unable to pop the current ImagickDraw object",
    )
}
pub(super) fn imagickdraw_push(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let status = unsafe { ffi::PushDrawingWand(wand) };
    methods_draw_status(
        vm,
        wand,
        status,
        "Unable to push the current ImagickDraw object",
    )
}
fn methods_draw_status(
    vm: &mut Vm,
    wand: *mut ffi::DrawingWand,
    status: i32,
    fallback: &str,
) -> Zval {
    bool_status_draw(vm, wand, status, fallback)
}
pub(super) fn imagickdraw_getfontresolution(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let mut x = 0.0;
    let mut y = 0.0;
    let status = unsafe { ffi::DrawGetFontResolution(wand, &mut x, &mut y) };
    if status == 0 {
        return throw_class(
            vm,
            "ImagickDrawException",
            "Unable to push the current ImagickDraw object",
            2,
        );
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "x", Zval::Double(x));
    ext_kit::put(&mut a, "y", Zval::Double(y));
    Zval::arr(a)
}
pub(super) fn imagickdraw_getbordercolor(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let pixel = unsafe { ffi::NewPixelWand() };
    unsafe {
        ffi::DrawGetBorderColor(wand, pixel);
    }
    wand::new_pixel(vm, pixel, false)
}
pub(super) fn imagickdraw_setbordercolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::draw_wand(vm, false) else {
        return Zval::Null;
    };
    let Some(pixel) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    unsafe {
        ffi::DrawSetBorderColor(wand, pixel.wand);
    }
    Zval::Bool(true)
}
