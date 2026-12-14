//! PHP's `gd` extension over system libgd (`libgd.3.dylib`).

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::ffi::{CString, c_char, c_int, c_uint, c_void};

use super::{BuiltinClass, arg, has_arg};
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::object::Extra;
use crate::vm::Vm;
use crate::zval::Zval;

#[repr(C)]
#[allow(non_camel_case_types)]
pub struct gdImage {
    pub pixels: *mut *mut u8,
    pub sx: c_int,
    pub sy: c_int,
    pub colors_total: c_int,
    pub red: [c_int; 256],
    pub green: [c_int; 256],
    pub blue: [c_int; 256],
    pub open: [c_int; 256],
    pub transparent: c_int,
    pub poly_ints: *mut c_int,
    pub poly_allocated: c_int,
    pub brush: *mut gdImage,
    pub tile: *mut gdImage,
    pub brush_color_map: [c_int; 256],
    pub tile_color_map: [c_int; 256],
    pub style_length: c_int,
    pub style_pos: c_int,
    pub style: *mut c_int,
    pub interlace: c_int,
    pub thick: c_int,
    pub alpha: [c_int; 256],
    pub true_color: c_int,
    pub tpixels: *mut *mut c_int,
    pub alpha_blending_flag: c_int,
    pub save_alpha_flag: c_int,
    pub aa: c_int,
    pub aa_color: c_int,
    pub aa_dont_blend: c_int,
    pub cx1: c_int,
    pub cy1: c_int,
    pub cx2: c_int,
    pub cy2: c_int,
    pub res_x: c_uint,
    pub res_y: c_uint,
    pub palette_quantization_method: c_int,
    pub palette_quantization_speed: c_int,
    pub palette_quantization_min_quality: c_int,
    pub palette_quantization_max_quality: c_int,
    pub interpolation_id: c_int,
    pub interpolation: *mut c_void,
}

#[repr(C)]
#[allow(non_camel_case_types)]
pub struct gdFont {
    pub nchars: c_int,
    pub offset: c_int,
    pub w: c_int,
    pub h: c_int,
    pub data: *mut c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_camel_case_types)]
pub struct gdPoint {
    pub x: c_int,
    pub y: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_camel_case_types)]
pub struct gdRect {
    pub x: c_int,
    pub y: c_int,
    pub width: c_int,
    pub height: c_int,
}

#[repr(C)]
#[allow(non_camel_case_types)]
pub struct gdIOCtx {
    pub get_c: Option<unsafe extern "C" fn(*mut gdIOCtx) -> c_int>,
    pub get_buf: Option<unsafe extern "C" fn(*mut gdIOCtx, *mut c_void, c_int) -> c_int>,
    pub put_c: Option<unsafe extern "C" fn(*mut gdIOCtx, c_int)>,
    pub put_buf: Option<unsafe extern "C" fn(*mut gdIOCtx, *const c_void, c_int) -> c_int>,
    pub seek: Option<unsafe extern "C" fn(*mut gdIOCtx, c_int) -> c_int>,
    pub tell: Option<unsafe extern "C" fn(*mut gdIOCtx) -> libc::c_long>,
    pub gd_free: Option<unsafe extern "C" fn(*mut gdIOCtx)>,
    pub data: *mut c_void,
}

unsafe extern "C" {
    fn gdImageCreate(sx: c_int, sy: c_int) -> *mut gdImage;
    fn gdImageCreateTrueColor(sx: c_int, sy: c_int) -> *mut gdImage;
    fn gdImageDestroy(im: *mut gdImage);

    fn gdImageColorAllocate(im: *mut gdImage, r: c_int, g: c_int, b: c_int) -> c_int;
    fn gdImageColorAllocateAlpha(im: *mut gdImage, r: c_int, g: c_int, b: c_int, a: c_int)
    -> c_int;
    fn gdImageColorDeallocate(im: *mut gdImage, color: c_int);
    fn gdImageColorResolve(im: *mut gdImage, r: c_int, g: c_int, b: c_int) -> c_int;
    fn gdImageColorResolveAlpha(im: *mut gdImage, r: c_int, g: c_int, b: c_int, a: c_int) -> c_int;
    fn gdImageColorClosest(im: *mut gdImage, r: c_int, g: c_int, b: c_int) -> c_int;
    fn gdImageColorClosestAlpha(im: *mut gdImage, r: c_int, g: c_int, b: c_int, a: c_int) -> c_int;
    fn gdImageColorClosestHWB(im: *mut gdImage, r: c_int, g: c_int, b: c_int) -> c_int;
    fn gdImageColorExact(im: *mut gdImage, r: c_int, g: c_int, b: c_int) -> c_int;
    fn gdImageColorExactAlpha(im: *mut gdImage, r: c_int, g: c_int, b: c_int, a: c_int) -> c_int;
    fn gdImageColorTransparent(im: *mut gdImage, color: c_int);

    fn gdImagePaletteCopy(dst: *mut gdImage, src: *mut gdImage);
    fn gdImageTrueColorToPalette(im: *mut gdImage, ditherFlag: c_int, colorsWanted: c_int)
    -> c_int;
    fn gdImagePaletteToTrueColor(im: *mut gdImage) -> c_int;

    fn gdImageInterlace(im: *mut gdImage, interlaceArg: c_int);
    fn gdImageAlphaBlending(im: *mut gdImage, alphaBlendingFlag: c_int);
    fn gdImageSaveAlpha(im: *mut gdImage, saveAlphaFlag: c_int);
    fn gdImageSetResolution(im: *mut gdImage, res_x: c_uint, res_y: c_uint);

    fn gdImageSetPixel(im: *mut gdImage, x: c_int, y: c_int, color: c_int);
    fn gdImageLine(im: *mut gdImage, x1: c_int, y1: c_int, x2: c_int, y2: c_int, color: c_int);
    fn gdImageDashedLine(
        im: *mut gdImage,
        x1: c_int,
        y1: c_int,
        x2: c_int,
        y2: c_int,
        color: c_int,
    );
    fn gdImageRectangle(im: *mut gdImage, x1: c_int, y1: c_int, x2: c_int, y2: c_int, color: c_int);
    fn gdImageFilledRectangle(
        im: *mut gdImage,
        x1: c_int,
        y1: c_int,
        x2: c_int,
        y2: c_int,
        color: c_int,
    );
    fn gdImageArc(
        im: *mut gdImage,
        cx: c_int,
        cy: c_int,
        w: c_int,
        h: c_int,
        s: c_int,
        e: c_int,
        color: c_int,
    );
    fn gdImageFilledArc(
        im: *mut gdImage,
        cx: c_int,
        cy: c_int,
        w: c_int,
        h: c_int,
        s: c_int,
        e: c_int,
        color: c_int,
        style: c_int,
    );
    fn gdImageEllipse(im: *mut gdImage, cx: c_int, cy: c_int, w: c_int, h: c_int, color: c_int);
    fn gdImageFilledEllipse(
        im: *mut gdImage,
        cx: c_int,
        cy: c_int,
        w: c_int,
        h: c_int,
        color: c_int,
    );
    fn gdImageFillToBorder(im: *mut gdImage, x: c_int, y: c_int, border: c_int, color: c_int);
    fn gdImageFill(im: *mut gdImage, x: c_int, y: c_int, color: c_int);
    fn gdImagePolygon(im: *mut gdImage, p: *mut gdPoint, n: c_int, c: c_int);
    fn gdImageOpenPolygon(im: *mut gdImage, p: *mut gdPoint, n: c_int, c: c_int);
    fn gdImageFilledPolygon(im: *mut gdImage, p: *mut gdPoint, n: c_int, c: c_int);
    fn gdImageSetStyle(im: *mut gdImage, style: *mut c_int, styleLength: c_int);
    fn gdImageSetThickness(im: *mut gdImage, thickness: c_int);
    fn gdImageSetBrush(im: *mut gdImage, brush: *mut gdImage);
    fn gdImageSetTile(im: *mut gdImage, tile: *mut gdImage);
    fn gdImageSetAntiAliased(im: *mut gdImage, c: c_int);
    fn gdImageSetClip(im: *mut gdImage, x1: c_int, y1: c_int, x2: c_int, y2: c_int);
    fn gdImageGetClip(
        im: *mut gdImage,
        x1P: *mut c_int,
        y1P: *mut c_int,
        x2P: *mut c_int,
        y2P: *mut c_int,
    );
    fn gdImageColorMatch(im1: *mut gdImage, im2: *mut gdImage) -> c_int;

    fn gdNewDynamicCtx(size: c_int, data: *mut c_void) -> *mut gdIOCtx;
    fn gdNewDynamicCtxEx(size: c_int, data: *mut c_void, freeFlag: c_int) -> *mut gdIOCtx;
    fn gdDPExtractData(ctx: *mut gdIOCtx, size: *mut c_int) -> *mut c_void;

    fn gdImageCreateFromPngCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromGifCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromJpegCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromWebpCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromAvifCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromBmpCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromTgaCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromWBMPCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromXbm(fd: *mut libc::FILE) -> *mut gdImage;
    fn gdImageCreateFromGdCtx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromGd2Ctx(in_ctx: *mut gdIOCtx) -> *mut gdImage;
    fn gdImageCreateFromGd2PartCtx(
        in_ctx: *mut gdIOCtx,
        srcx: c_int,
        srcy: c_int,
        w: c_int,
        h: c_int,
    ) -> *mut gdImage;

    fn gdImagePngCtxEx(im: *mut gdImage, out: *mut gdIOCtx, level: c_int);
    fn gdImageJpegCtx(im: *mut gdImage, out: *mut gdIOCtx, quality: c_int);
    fn gdImageGifCtx(im: *mut gdImage, out: *mut gdIOCtx);
    fn gdImageWebpCtx(im: *mut gdImage, out: *mut gdIOCtx, quantization: c_int);
    fn gdImageAvifCtx(im: *mut gdImage, out: *mut gdIOCtx, quality: c_int, speed: c_int);
    fn gdImageBmpCtx(im: *mut gdImage, out: *mut gdIOCtx, compression: c_int);
    fn gdImageWBMPCtx(im: *mut gdImage, fg: c_int, out: *mut gdIOCtx);
    fn gdImageXbmCtx(im: *mut gdImage, file_name: *const c_char, fg: c_int, out: *mut gdIOCtx);
    fn gdImageGd(im: *mut gdImage, out: *mut libc::FILE);
    fn gdImageGd2(im: *mut gdImage, out: *mut libc::FILE, cs: c_int, fmt: c_int);
    fn gdImageGdPtr(im: *mut gdImage, size: *mut c_int) -> *mut c_void;
    fn gdImageGd2Ptr(im: *mut gdImage, cs: c_int, fmt: c_int, size: *mut c_int) -> *mut c_void;

    fn gdImageCopy(
        dst: *mut gdImage,
        src: *mut gdImage,
        dstX: c_int,
        dstY: c_int,
        srcX: c_int,
        srcY: c_int,
        w: c_int,
        h: c_int,
    );
    fn gdImageCopyMerge(
        dst: *mut gdImage,
        src: *mut gdImage,
        dstX: c_int,
        dstY: c_int,
        srcX: c_int,
        srcY: c_int,
        w: c_int,
        h: c_int,
        pct: c_int,
    );
    fn gdImageCopyMergeGray(
        dst: *mut gdImage,
        src: *mut gdImage,
        dstX: c_int,
        dstY: c_int,
        srcX: c_int,
        srcY: c_int,
        w: c_int,
        h: c_int,
        pct: c_int,
    );
    fn gdImageCopyResized(
        dst: *mut gdImage,
        src: *mut gdImage,
        dstX: c_int,
        dstY: c_int,
        srcX: c_int,
        srcY: c_int,
        dstW: c_int,
        dstH: c_int,
        srcW: c_int,
        srcH: c_int,
    );
    fn gdImageCopyResampled(
        dst: *mut gdImage,
        src: *mut gdImage,
        dstX: c_int,
        dstY: c_int,
        srcX: c_int,
        srcY: c_int,
        dstW: c_int,
        dstH: c_int,
        srcW: c_int,
        srcH: c_int,
    );
    fn gdImageCrop(src: *mut gdImage, crop: *const gdRect) -> *mut gdImage;
    fn gdImageCropAuto(im: *mut gdImage, mode: c_uint) -> *mut gdImage;
    fn gdImageCropThreshold(im: *mut gdImage, color: c_uint, threshold: f32) -> *mut gdImage;
    fn gdImageScale(src: *const gdImage, new_width: c_uint, new_height: c_uint) -> *mut gdImage;
    fn gdImageRotateInterpolated(src: *const gdImage, angle: f32, bgcolor: c_int) -> *mut gdImage;
    fn gdImageSetInterpolationMethod(im: *mut gdImage, id: c_int) -> c_int;

    fn gdImageFlipVertical(im: *mut gdImage);
    fn gdImageFlipHorizontal(im: *mut gdImage);
    fn gdImageFlipBoth(im: *mut gdImage);

    fn gdImageNegate(src: *mut gdImage) -> c_int;
    fn gdImageGrayScale(src: *mut gdImage) -> c_int;
    fn gdImageBrightness(src: *mut gdImage, brightness: c_int) -> c_int;
    fn gdImageContrast(src: *mut gdImage, contrast: f64) -> c_int;
    fn gdImageColor(
        src: *mut gdImage,
        red: c_int,
        green: c_int,
        blue: c_int,
        alpha: c_int,
    ) -> c_int;
    fn gdImageEdgeDetectQuick(src: *mut gdImage) -> c_int;
    fn gdImageEmboss(src: *mut gdImage) -> c_int;
    fn gdImageGaussianBlur(src: *mut gdImage) -> c_int;
    fn gdImageSelectiveBlur(src: *mut gdImage) -> c_int;
    fn gdImageMeanRemoval(src: *mut gdImage) -> c_int;
    fn gdImageSmooth(src: *mut gdImage, weight: f32) -> c_int;
    fn gdImagePixelate(im: *mut gdImage, block_size: c_int, mode: c_uint) -> c_int;
    fn gdImageScatter(im: *mut gdImage, sub: c_int, plus: c_int) -> c_int;
    fn gdImageScatterColor(
        im: *mut gdImage,
        sub: c_int,
        plus: c_int,
        colors: *mut c_int,
        num_colors: c_int,
    ) -> c_int;
    fn gdImageConvolution(
        src: *mut gdImage,
        filter: *const [f32; 3],
        div: f32,
        offset: f32,
    ) -> c_int;
    fn gdTransformAffineGetImage(
        dst: *mut *mut gdImage,
        src: *const gdImage,
        src_area: *mut gdRect,
        affine: *const f64,
    ) -> c_int;
    fn gdAffineTranslate(dst: *mut f64, offset_x: f64, offset_y: f64) -> c_int;
    fn gdAffineScale(dst: *mut f64, scale_x: f64, scale_y: f64) -> c_int;
    fn gdAffineRotate(dst: *mut f64, angle: f64) -> c_int;
    fn gdAffineShearHorizontal(dst: *mut f64, angle: f64) -> c_int;
    fn gdAffineShearVertical(dst: *mut f64, angle: f64) -> c_int;
    fn gdAffineConcat(dst: *mut f64, m1: *const f64, m2: *const f64) -> c_int;

    fn gdSetErrorMethod(method: Option<GdErrorMethod>);

    fn gdImageChar(im: *mut gdImage, f: *mut gdFont, x: c_int, y: c_int, c: c_int, color: c_int);
    fn gdImageCharUp(im: *mut gdImage, f: *mut gdFont, x: c_int, y: c_int, c: c_int, color: c_int);

    static gdFontTiny: *mut gdFont;
    static gdFontSmall: *mut gdFont;
    static gdFontMediumBold: *mut gdFont;
    static gdFontLarge: *mut gdFont;
    static gdFontGiant: *mut gdFont;

    fn gdImageStringFT(
        im: *mut gdImage,
        brect: *mut c_int,
        fg: c_int,
        fontlist: *const c_char,
        ptsize: f64,
        angle: f64,
        x: c_int,
        y: c_int,
        string: *const c_char,
    ) -> *mut c_char;
    fn gdImageStringFTEx(
        im: *mut gdImage,
        brect: *mut c_int,
        fg: c_int,
        fontlist: *const c_char,
        ptsize: f64,
        angle: f64,
        x: c_int,
        y: c_int,
        string: *const c_char,
        strex: *mut gdFTStringExtra,
    ) -> *mut c_char;
}

#[repr(C)]
pub struct gdFTStringExtra {
    pub flags: c_int,
    pub linespacing: f64,
    pub charmap: c_int,
    pub hdpi: c_int,
    pub vdpi: c_int,
    pub xshow: *mut c_char,
    pub fontpath: *mut c_char,
}

const GD_FTEX_LINESPACE: c_int = 1;

// `php_gd_error_method`: libgd reports through this callback, and PHP turns
// each message into a diagnostic prefixed with the running function name.
type GdErrorMethod = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);

thread_local! {
    static GD_ERRORS: RefCell<Vec<(c_int, String)>> = const { RefCell::new(Vec::new()) };
}

/// `gdSetErrorMethod` hands us a `va_list`; on Apple arm64 that is a plain
/// pointer, so passing it through as `*mut c_void` is ABI-correct.
unsafe extern "C" fn gd_error_method(level: c_int, fmt: *const c_char, ap: *mut c_void) {
    unsafe extern "C" {
        fn vsnprintf(s: *mut c_char, n: usize, fmt: *const c_char, ap: *mut c_void) -> c_int;
    }
    if fmt.is_null() {
        return;
    }
    let mut buf = vec![0u8; 4096];
    let n = unsafe { vsnprintf(buf.as_mut_ptr() as *mut c_char, buf.len(), fmt, ap) };
    if n <= 0 {
        return;
    }
    let len = (n as usize).min(buf.len() - 1);
    let msg = String::from_utf8_lossy(&buf[..len]).into_owned();
    GD_ERRORS.with(|c| c.borrow_mut().push((level, msg)));
}

fn flush_gd_errors(vm: &mut Vm) {
    let errors = GD_ERRORS.with(|c| c.borrow_mut().split_off(0));
    if errors.is_empty() {
        return;
    }
    let mut fname = vm.current_function_name();
    if fname.is_empty() {
        fname = "Unknown".into();
    }
    for (level, msg) in errors {
        // LOG_NOTICE (5), LOG_INFO (6) and LOG_DEBUG (7) become notices;
        // LOG_WARNING (4) a warning; everything else an error (gd.c:309).
        match level {
            4 => vm.warn(format!("{fname}(): {msg}")),
            5..=7 => vm.notice(format!("{fname}(): {msg}")),
            _ => vm.error(crate::vm::errors::E::WARNING, format!("{fname}(): {msg}")),
        }
    }
}

/// Wrap every gd builtin so libgd's own diagnostics are attributed to it.
macro_rules! gd_fn {
    ($f:ident) => {{
        fn wrapper(vm: &mut Vm, args: &mut CallArgs) -> Zval {
            let r = $f(vm, args);
            flush_gd_errors(vm);
            r
        }
        wrapper as BuiltinFn
    }};
}

const GD_ANTI_ALIASED: c_int = -7;

pub struct GdImageData {
    pub ptr: *mut gdImage,
    pub brush: Option<Zval>,
    pub tile: Option<Zval>,
}

impl Drop for GdImageData {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                gdImageDestroy(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct GdFontData {
    pub ptr: *mut gdFont,
    pub custom: bool,
}

impl Drop for GdFontData {
    fn drop(&mut self) {
        if self.custom && !self.ptr.is_null() {
            unsafe {
                if !(*self.ptr).data.is_null() {
                    libc::free((*self.ptr).data as *mut c_void);
                }
                libc::free(self.ptr as *mut c_void);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub static GD_IMAGE: BuiltinClass = BuiltinClass {
    name: "gdimage",
    methods: &[],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("You cannot initialize a GdImage object except through helper functions"),
};

pub static GD_FONT: BuiltinClass = BuiltinClass {
    name: "gdfont",
    methods: &[],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("You cannot initialize a GdFont object except through helper functions"),
};

pub(crate) fn wrap_image(vm: &mut Vm, im: *mut gdImage) -> Zval {
    if im.is_null() {
        return Zval::Bool(false);
    }
    let Some(ce) = vm.find_class(b"GdImage") else {
        unsafe { gdImageDestroy(im) };
        return Zval::Bool(false);
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = Extra::Native(Box::new(GdImageData {
        ptr: im,
        brush: None,
        tile: None,
    }));
    Zval::Obj(obj)
}

pub fn wrap_font(vm: &mut Vm, font: *mut gdFont) -> Zval {
    let Some(ce) = vm.find_class(b"GdFont") else {
        return Zval::Bool(false);
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = Extra::Native(Box::new(GdFontData {
        ptr: font,
        custom: true,
    }));
    Zval::Obj(obj)
}

/// `php_find_gd_font`: a GdFont object wins over the integer selector; values
/// outside 1..=5 clamp to tiny/giant.
fn find_font(vm: &mut Vm, val: &Zval, arg_idx: usize) -> Option<*mut gdFont> {
    match val.deref() {
        Zval::Obj(obj) => {
            let extra = obj.extra.borrow();
            if let Extra::Native(b) = &*extra
                && let Some(d) = b.downcast_ref::<GdFontData>()
            {
                return Some(d.ptr);
            }
            vm.arg_type_error(
                arg_idx,
                &format!("must be of type GdFont|int, {} given", val.value_name()),
            );
            None
        }
        Zval::Long(n) => Some(unsafe {
            match n {
                1 => gdFontTiny,
                2 => gdFontSmall,
                3 => gdFontMediumBold,
                4 => gdFontLarge,
                5 => gdFontGiant,
                n if n < 1 => gdFontTiny,
                _ => gdFontGiant,
            }
        }),
        _ => {
            vm.arg_type_error(
                arg_idx,
                &format!("must be of type GdFont|int, {} given", val.value_name()),
            );
            None
        }
    }
}

pub fn get_image(vm: &mut Vm, val: &Zval, arg_idx: usize) -> Option<*mut gdImage> {
    match val.deref() {
        Zval::Obj(obj) => {
            let extra = obj.extra.borrow();
            if let Extra::Native(b) = &*extra
                && let Some(d) = b.downcast_ref::<GdImageData>()
            {
                return Some(d.ptr);
            }
            vm.arg_type_error(
                arg_idx,
                &format!("must be of type GdImage, {} given", val.value_name()),
            );
            None
        }
        _ => {
            vm.arg_type_error(
                arg_idx,
                &format!("must be of type GdImage, {} given", val.value_name()),
            );
            None
        }
    }
}

fn check_rgba_range(vm: &mut Vm, val: i64, max: i64, arg_idx: usize) -> bool {
    if !(0..=max).contains(&val) {
        vm.arg_value_error(arg_idx, &format!("must be between 0 and {max} (inclusive)"));
        return false;
    }
    true
}

fn imagecreate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = crate::vm::ops::to_long(&arg(args, 0));
    let h = crate::vm::ops::to_long(&arg(args, 1));
    if w <= 0 || w >= i32::MAX as i64 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    if h <= 0 || h >= i32::MAX as i64 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    let im = unsafe { gdImageCreate(w as c_int, h as c_int) };
    wrap_image(vm, im)
}

fn imagecreatetruecolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let w = crate::vm::ops::to_long(&arg(args, 0));
    let h = crate::vm::ops::to_long(&arg(args, 1));
    if w <= 0 || w >= i32::MAX as i64 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    if h <= 0 || h >= i32::MAX as i64 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    let im = unsafe { gdImageCreateTrueColor(w as c_int, h as c_int) };
    wrap_image(vm, im)
}

fn imagesx(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let sx = unsafe { (*im).sx };
    Zval::Long(sx as i64)
}

fn imagesy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let sy = unsafe { (*im).sy };
    Zval::Long(sy as i64)
}

fn imageistruecolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let tc = unsafe { (*im).true_color != 0 };
    Zval::Bool(tc)
}

fn imagetypes(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(495)
}

fn imagecolorallocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
    {
        return Zval::Null;
    }
    let ct = unsafe { gdImageColorAllocate(im, red as c_int, green as c_int, blue as c_int) };
    if ct < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(ct as i64)
    }
}

fn imagecolorallocatealpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    let alpha = crate::vm::ops::to_long(&arg(args, 4));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
        || !check_rgba_range(vm, alpha, 127, 5)
    {
        return Zval::Null;
    }
    let ct = unsafe {
        gdImageColorAllocateAlpha(
            im,
            red as c_int,
            green as c_int,
            blue as c_int,
            alpha as c_int,
        )
    };
    if ct < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(ct as i64)
    }
}

fn imagecolordeallocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 1));
    if unsafe { (*im).true_color != 0 } {
        return Zval::Bool(true);
    }
    let total = unsafe { (*im).colors_total } as i64;
    if index >= 0 && index < total {
        unsafe { gdImageColorDeallocate(im, index as c_int) };
        Zval::Bool(true)
    } else {
        vm.arg_value_error(2, &format!("must be between 0 and {total}"));
        Zval::Null
    }
}

fn imagecolorresolve(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
    {
        return Zval::Null;
    }
    let ct = unsafe { gdImageColorResolve(im, red as c_int, green as c_int, blue as c_int) };
    Zval::Long(ct as i64)
}

fn imagecolorresolvealpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    let alpha = crate::vm::ops::to_long(&arg(args, 4));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
        || !check_rgba_range(vm, alpha, 127, 5)
    {
        return Zval::Null;
    }
    let ct = unsafe {
        gdImageColorResolveAlpha(
            im,
            red as c_int,
            green as c_int,
            blue as c_int,
            alpha as c_int,
        )
    };
    Zval::Long(ct as i64)
}

fn imagecolorclosest(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
    {
        return Zval::Null;
    }
    let ct = unsafe { gdImageColorClosest(im, red as c_int, green as c_int, blue as c_int) };
    Zval::Long(ct as i64)
}

fn imagecolorclosestalpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    let alpha = crate::vm::ops::to_long(&arg(args, 4));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
        || !check_rgba_range(vm, alpha, 127, 5)
    {
        return Zval::Null;
    }
    let ct = unsafe {
        gdImageColorClosestAlpha(
            im,
            red as c_int,
            green as c_int,
            blue as c_int,
            alpha as c_int,
        )
    };
    Zval::Long(ct as i64)
}

fn imagecolorclosesthwb(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
    {
        return Zval::Null;
    }
    let ct = unsafe { gdImageColorClosestHWB(im, red as c_int, green as c_int, blue as c_int) };
    Zval::Long(ct as i64)
}

fn imagecolorexact(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
    {
        return Zval::Null;
    }
    let ct = unsafe { gdImageColorExact(im, red as c_int, green as c_int, blue as c_int) };
    Zval::Long(ct as i64)
}

fn imagecolorexactalpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let red = crate::vm::ops::to_long(&arg(args, 1));
    let green = crate::vm::ops::to_long(&arg(args, 2));
    let blue = crate::vm::ops::to_long(&arg(args, 3));
    let alpha = crate::vm::ops::to_long(&arg(args, 4));
    if !check_rgba_range(vm, red, 255, 2)
        || !check_rgba_range(vm, green, 255, 3)
        || !check_rgba_range(vm, blue, 255, 4)
        || !check_rgba_range(vm, alpha, 127, 5)
    {
        return Zval::Null;
    }
    let ct = unsafe {
        gdImageColorExactAlpha(
            im,
            red as c_int,
            green as c_int,
            blue as c_int,
            alpha as c_int,
        )
    };
    Zval::Long(ct as i64)
}

fn imagecolorat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1));
    let y = crate::vm::ops::to_long(&arg(args, 2));
    let is_tc = unsafe { (*im).true_color != 0 };
    let (sx, sy) = unsafe { ((*im).sx as i64, (*im).sy as i64) };
    if x < 0 || x >= sx || y < 0 || y >= sy {
        vm.notice(format!("imagecolorat(): {x},{y} is out of bounds"));
        return Zval::Bool(false);
    }
    if is_tc {
        unsafe {
            if (*im).tpixels.is_null() {
                vm.notice(format!("imagecolorat(): {x},{y} is out of bounds"));
                return Zval::Bool(false);
            }
            let row = *(*im).tpixels.add(y as usize);
            let pixel = *row.add(x as usize);
            Zval::Long(pixel as i64)
        }
    } else {
        unsafe {
            if (*im).pixels.is_null() {
                vm.notice(format!("imagecolorat(): {x},{y} is out of bounds"));
                return Zval::Bool(false);
            }
            let row = *(*im).pixels.add(y as usize);
            let pixel = *row.add(x as usize);
            Zval::Long(pixel as i64)
        }
    }
}

fn imagecolorsforindex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 1));
    let is_tc = unsafe { (*im).true_color != 0 };
    let colors_total = unsafe { (*im).colors_total } as i64;
    if (index >= 0 && is_tc) || (!is_tc && index >= 0 && index < colors_total) {
        let col = index as c_int;
        let (r, g, b, a) = if is_tc {
            (
                ((col >> 16) & 0xff) as i64,
                ((col >> 8) & 0xff) as i64,
                (col & 0xff) as i64,
                ((col >> 24) & 0x7f) as i64,
            )
        } else {
            unsafe {
                let idx = col as usize;
                (
                    (*im).red[idx] as i64,
                    (*im).green[idx] as i64,
                    (*im).blue[idx] as i64,
                    (*im).alpha[idx] as i64,
                )
            }
        };
        let mut arr = ZArray::new();
        arr.set("red".into(), Zval::Long(r));
        arr.set("green".into(), Zval::Long(green_val(g)));
        arr.set("blue".into(), Zval::Long(b));
        arr.set("alpha".into(), Zval::Long(a));
        Zval::arr(arr)
    } else {
        vm.arg_value_error(2, "is out of range");
        Zval::Null
    }
}

#[inline(always)]
fn green_val(g: i64) -> i64 {
    g
}

fn imagecolorset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let color = crate::vm::ops::to_long(&arg(args, 1));
    let red = crate::vm::ops::to_long(&arg(args, 2));
    let green = crate::vm::ops::to_long(&arg(args, 3));
    let blue = crate::vm::ops::to_long(&arg(args, 4));
    let alpha = if has_arg(args, 5) {
        crate::vm::ops::to_long(&arg(args, 5))
    } else {
        0
    };
    if !check_rgba_range(vm, red, 255, 3)
        || !check_rgba_range(vm, green, 255, 4)
        || !check_rgba_range(vm, blue, 255, 5)
        || !check_rgba_range(vm, alpha, 127, 6)
    {
        return Zval::Null;
    }
    let colors_total = unsafe { (*im).colors_total } as i64;
    if color >= 0 && color < colors_total {
        let idx = color as usize;
        unsafe {
            (*im).red[idx] = red as c_int;
            (*im).green[idx] = green as c_int;
            (*im).blue[idx] = blue as c_int;
            (*im).alpha[idx] = alpha as c_int;
        }
        Zval::Null
    } else {
        Zval::Bool(false)
    }
}

fn imagecolorstotal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let total = unsafe { (*im).colors_total };
    Zval::Long(total as i64)
}

fn imagecolortransparent(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    if has_arg(args, 1) && !arg(args, 1).is_null() {
        let col = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
        unsafe { gdImageColorTransparent(im, col) };
    }
    let trans = unsafe { (*im).transparent };
    Zval::Long(trans as i64)
}

fn imageinterlace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    if has_arg(args, 1) && !arg(args, 1).is_null() {
        let enable = if crate::vm::ops::truthy(&arg(args, 1)) {
            1
        } else {
            0
        };
        unsafe { gdImageInterlace(im, enable) };
    }
    let interlaced = unsafe { (*im).interlace != 0 };
    Zval::Bool(interlaced)
}

fn imagealphablending(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let blend = if crate::vm::ops::truthy(&arg(args, 1)) {
        1
    } else {
        0
    };
    unsafe { gdImageAlphaBlending(im, blend) };
    Zval::Bool(true)
}

fn imagesavealpha(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let save = if crate::vm::ops::truthy(&arg(args, 1)) {
        1
    } else {
        0
    };
    unsafe { gdImageSaveAlpha(im, save) };
    Zval::Bool(true)
}

fn imageantialias(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let alias = if crate::vm::ops::truthy(&arg(args, 1)) {
        1
    } else {
        0
    };
    unsafe {
        if (*im).true_color != 0 {
            (*im).aa = alias;
        }
    }
    Zval::Bool(true)
}

fn imageresolution(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let has_x = has_arg(args, 1) && !arg(args, 1).is_null();
    let has_y = has_arg(args, 2) && !arg(args, 2).is_null();
    if has_x && has_y {
        let rx = crate::vm::ops::to_long(&arg(args, 1));
        let ry = crate::vm::ops::to_long(&arg(args, 2));
        if rx < 0 || rx > u32::MAX as i64 {
            vm.arg_value_error(2, &format!("must be between 0 and {}", u32::MAX));
            return Zval::Null;
        }
        if ry < 0 || ry > u32::MAX as i64 {
            vm.arg_value_error(3, &format!("must be between 0 and {}", u32::MAX));
            return Zval::Null;
        }
        unsafe { gdImageSetResolution(im, rx as c_uint, ry as c_uint) };
        Zval::Bool(true)
    } else if has_x && !has_y {
        let rx = crate::vm::ops::to_long(&arg(args, 1));
        if rx < 0 || rx > u32::MAX as i64 {
            vm.arg_value_error(2, &format!("must be between 0 and {}", u32::MAX));
            return Zval::Null;
        }
        unsafe { gdImageSetResolution(im, rx as c_uint, rx as c_uint) };
        Zval::Bool(true)
    } else if !has_x && has_y {
        let ry = crate::vm::ops::to_long(&arg(args, 2));
        if ry < 0 || ry > u32::MAX as i64 {
            vm.arg_value_error(3, &format!("must be between 0 and {}", u32::MAX));
            return Zval::Null;
        }
        unsafe { gdImageSetResolution(im, ry as c_uint, ry as c_uint) };
        Zval::Bool(true)
    } else {
        let (rx, ry) = unsafe { ((*im).res_x as i64, (*im).res_y as i64) };
        let mut arr = ZArray::new();
        arr.push(Zval::Long(rx));
        arr.push(Zval::Long(ry));
        Zval::arr(arr)
    }
}

fn imagepalettecopy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    unsafe { gdImagePaletteCopy(dst, src) };
    Zval::Null
}

fn imagetruecolortopalette(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let dither = if crate::vm::ops::truthy(&arg(args, 1)) {
        1
    } else {
        0
    };
    let ncolors = crate::vm::ops::to_long(&arg(args, 2));
    if ncolors <= 0 || ncolors > i32::MAX as i64 {
        vm.arg_value_error(3, &format!("must be between 1 and {}", i32::MAX));
        return Zval::Null;
    }
    let res = unsafe { gdImageTrueColorToPalette(im, dither, ncolors as c_int) };
    if res != 0 {
        Zval::Bool(true)
    } else {
        vm.warn("imagetruecolortopalette(): Couldn't convert to palette");
        Zval::Bool(false)
    }
}

fn imagepalettetotruecolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let res = unsafe { gdImagePaletteToTrueColor(im) };
    Zval::Bool(res != 0)
}

fn imagegammacorrect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let input = crate::vm::ops::to_double(&arg(args, 1));
    let output = crate::vm::ops::to_double(&arg(args, 2));
    if input <= 0.0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if !input.is_finite() {
        vm.arg_value_error(2, "must be finite");
        return Zval::Null;
    }
    if output <= 0.0 {
        vm.arg_value_error(3, "must be greater than 0");
        return Zval::Null;
    }
    if !output.is_finite() {
        vm.arg_value_error(3, "must be finite");
        return Zval::Null;
    }
    let gamma = input / output;
    unsafe {
        if (*im).true_color != 0 {
            let sy = (*im).sy as usize;
            let sx = (*im).sx as usize;
            for y in 0..sy {
                let row = *(*im).tpixels.add(y);
                for x in 0..sx {
                    let c = *row.add(x);
                    let r = ((c >> 16) & 0xff) as f64;
                    let g = ((c >> 8) & 0xff) as f64;
                    let b = (c & 0xff) as f64;
                    let a = (c >> 24) & 0x7f;
                    let nr = ((r / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
                    let ng = ((g / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
                    let nb = ((b / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
                    *row.add(x) = (a << 24) | (nr << 16) | (ng << 8) | nb;
                }
            }
        } else {
            let total = (*im).colors_total as usize;
            for i in 0..total {
                let r = (*im).red[i] as f64;
                let g = (*im).green[i] as f64;
                let b = (*im).blue[i] as f64;
                (*im).red[i] = ((r / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
                (*im).green[i] = ((g / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
                (*im).blue[i] = ((b / 255.0).powf(gamma) * 255.0 + 0.5) as c_int;
            }
        }
    }
    Zval::Bool(true)
}

fn imagedestroy(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}

fn imagesetpixel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    unsafe { gdImageSetPixel(im, x, y, col) };
    Zval::Bool(true)
}

fn imageline(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x1 = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y1 = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let x2 = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let y2 = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let mut col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    unsafe {
        if (*im).aa != 0 {
            gdImageSetAntiAliased(im, col);
            col = GD_ANTI_ALIASED;
        }
        gdImageLine(im, x1, y1, x2, y2, col);
    }
    Zval::Bool(true)
}

fn imagedashedline(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x1 = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y1 = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let x2 = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let y2 = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    unsafe { gdImageDashedLine(im, x1, y1, x2, y2, col) };
    Zval::Bool(true)
}

fn imagerectangle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x1 = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y1 = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let x2 = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let y2 = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    unsafe { gdImageRectangle(im, x1, y1, x2, y2, col) };
    Zval::Bool(true)
}

fn imagefilledrectangle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x1 = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y1 = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let x2 = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let y2 = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    unsafe { gdImageFilledRectangle(im, x1, y1, x2, y2, col) };
    Zval::Bool(true)
}

fn imagearc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let cx = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let cy = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let w = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let h = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let mut st = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let mut e = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    if e < 0 {
        e %= 360;
    }
    if st < 0 {
        st %= 360;
    }
    unsafe { gdImageArc(im, cx, cy, w, h, st, e, col) };
    Zval::Bool(true)
}

fn imagefilledarc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let cx = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let cy = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let w = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let h = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let mut st = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let mut e = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    let style = crate::vm::ops::to_long(&arg(args, 8)) as c_int;
    if e < 0 {
        e %= 360;
    }
    if st < 0 {
        st %= 360;
    }
    unsafe { gdImageFilledArc(im, cx, cy, w, h, st, e, col, style) };
    Zval::Bool(true)
}

fn imageellipse(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let cx = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let cy = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let w = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let h = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    unsafe { gdImageEllipse(im, cx, cy, w, h, col) };
    Zval::Bool(true)
}

fn imagefilledellipse(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let cx = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let cy = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let w = crate::vm::ops::to_long(&arg(args, 3));
    let h = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    if w < 0 || w > i32::MAX as i64 {
        vm.arg_value_error(4, &format!("must be between 0 and {}", i32::MAX));
        return Zval::Null;
    }
    unsafe { gdImageFilledEllipse(im, cx, cy, w as c_int, h, col) };
    Zval::Bool(true)
}

fn imagefilltoborder(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let border = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    unsafe { gdImageFillToBorder(im, x, y, border, col) };
    Zval::Bool(true)
}

fn imagefill(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    unsafe { gdImageFill(im, x, y, col) };
    Zval::Bool(true)
}

fn helper_imagepolygon(vm: &mut Vm, args: &mut CallArgs, fn_name: &str, filled: i32) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let points_zval = arg(args, 1);
    let Zval::Arr(ref arr) = points_zval else {
        vm.arg_type_error(2, "array");
        return Zval::Null;
    };
    let col_is_null = !has_arg(args, 3) || arg(args, 3).is_null();
    let (npoints, mut col) = if col_is_null {
        let n = arr.len() as i64;
        if n % 2 != 0 {
            vm.arg_value_error(2, "must have an even number of elements");
            return Zval::Null;
        }
        (n / 2, crate::vm::ops::to_long(&arg(args, 2)))
    } else {
        vm.deprecated(format!(
            "{fn_name}(): Using the $num_points parameter is deprecated"
        ));
        (
            crate::vm::ops::to_long(&arg(args, 2)),
            crate::vm::ops::to_long(&arg(args, 3)),
        )
    };

    let nelem = arr.len() as i64;
    if npoints < 3 {
        if has_arg(args, 3) && !arg(args, 3).is_null() {
            vm.arg_value_error(3, "must be greater than or equal to 3");
        } else {
            vm.arg_value_error(2, "must have at least 3 points");
        }
        return Zval::Null;
    }
    if nelem < npoints * 2 {
        vm.throw_error(
            "ValueError",
            format!(
                "Trying to use {} points in array with only {} points",
                npoints,
                nelem / 2
            ),
        );
        return Zval::Null;
    }

    let mut points: Vec<gdPoint> = Vec::with_capacity(npoints as usize);
    for i in 0..npoints {
        let x = match arr.get_int(i * 2) {
            Some(z) => crate::vm::ops::to_long(&z) as c_int,
            None => 0,
        };
        let y = match arr.get_int(i * 2 + 1) {
            Some(z) => crate::vm::ops::to_long(&z) as c_int,
            None => 0,
        };
        points.push(gdPoint { x, y });
    }

    unsafe {
        if (*im).aa != 0 {
            gdImageSetAntiAliased(im, col as c_int);
            col = GD_ANTI_ALIASED as i64;
        }
        match filled {
            -1 => gdImageOpenPolygon(im, points.as_mut_ptr(), npoints as c_int, col as c_int),
            0 => gdImagePolygon(im, points.as_mut_ptr(), npoints as c_int, col as c_int),
            1 => gdImageFilledPolygon(im, points.as_mut_ptr(), npoints as c_int, col as c_int),
            _ => {}
        }
    }
    Zval::Bool(true)
}

fn imagepolygon(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagepolygon(vm, args, "imagepolygon", 0)
}

fn imageopenpolygon(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagepolygon(vm, args, "imageopenpolygon", -1)
}

fn imagefilledpolygon(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagepolygon(vm, args, "imagefilledpolygon", 1)
}

fn imagesetstyle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let style_zval = arg(args, 1);
    let Zval::Arr(ref arr) = style_zval else {
        vm.arg_type_error(2, "array");
        return Zval::Null;
    };
    if arr.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let mut styles: Vec<c_int> = Vec::with_capacity(arr.len());
    for (_, val) in arr.iter() {
        styles.push(crate::vm::ops::to_long(&val) as c_int);
    }
    unsafe {
        gdImageSetStyle(im, styles.as_mut_ptr(), styles.len() as c_int);
    }
    Zval::Bool(true)
}

fn imagesetthickness(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let thick = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    unsafe { gdImageSetThickness(im, thick) };
    Zval::Bool(true)
}

fn imagesetbrush(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a0 = arg(args, 0);
    let a1 = arg(args, 1);
    let Some(im) = get_image(vm, &a0, 1) else {
        return Zval::Null;
    };
    let Some(brush) = get_image(vm, &a1, 2) else {
        return Zval::Null;
    };
    unsafe { gdImageSetBrush(im, brush) };
    if let Zval::Obj(obj) = a0.deref() {
        obj.native(|d: &mut GdImageData| {
            d.brush = Some(a1.deref());
        });
    }
    Zval::Bool(true)
}

fn imagesettile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a0 = arg(args, 0);
    let a1 = arg(args, 1);
    let Some(im) = get_image(vm, &a0, 1) else {
        return Zval::Null;
    };
    let Some(tile) = get_image(vm, &a1, 2) else {
        return Zval::Null;
    };
    unsafe { gdImageSetTile(im, tile) };
    if let Zval::Obj(obj) = a0.deref() {
        obj.native(|d: &mut GdImageData| {
            d.tile = Some(a1.deref());
        });
    }
    Zval::Bool(true)
}

fn imagesetclip(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x1 = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y1 = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let x2 = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let y2 = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    unsafe { gdImageSetClip(im, x1, y1, x2, y2) };
    Zval::Bool(true)
}

fn imagegetclip(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mut x1 = 0;
    let mut y1 = 0;
    let mut x2 = 0;
    let mut y2 = 0;
    unsafe { gdImageGetClip(im, &mut x1, &mut y1, &mut x2, &mut y2) };
    let mut arr = ZArray::new();
    arr.push(Zval::Long(x1 as i64));
    arr.push(Zval::Long(y1 as i64));
    arr.push(Zval::Long(x2 as i64));
    arr.push(Zval::Long(y2 as i64));
    Zval::arr(arr)
}

fn imagecolormatch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im1) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(im2) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let res = unsafe { gdImageColorMatch(im1, im2) };
    match res {
        -1 => {
            vm.arg_value_error(1, "must be TrueColor");
            Zval::Null
        }
        -2 => {
            vm.arg_value_error(2, "must be Palette");
            Zval::Null
        }
        -3 => {
            vm.arg_value_error(2, "must be the same size as argument #1 ($im1)");
            Zval::Null
        }
        -4 => {
            vm.arg_value_error(2, "must have at least one color");
            Zval::Null
        }
        _ => Zval::Bool(true),
    }
}

fn imagelayereffect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let effect = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    unsafe { gdImageAlphaBlending(im, effect) };
    Zval::Bool(true)
}

/// `create_output_context`: validate the target before any encoding happens,
/// so a bad path wins over GD's own warnings.
fn check_output_target(vm: &mut Vm, file_arg: Option<&Zval>) -> bool {
    match file_arg {
        None | Some(Zval::Null) | Some(Zval::Str(_)) | Some(Zval::Resource(_)) => {}
        Some(other) => {
            let type_name = other.type_name();
            vm.arg_type_error(
                2,
                &format!("must be a file name or a stream resource, {type_name} given"),
            );
            return false;
        }
    }
    if let Some(Zval::Str(s)) = file_arg
        && s.contains(&0)
    {
        vm.arg_type_error(2, "must not contain null bytes");
        return false;
    }
    true
}

fn write_image_bytes(vm: &mut Vm, file_arg: Option<&Zval>, bytes: &[u8], fn_name: &str) -> Zval {
    match file_arg {
        None | Some(Zval::Null) => {
            vm.output_write(bytes);
            Zval::Bool(true)
        }
        Some(Zval::Str(s)) => {
            let Some(mut stream) =
                crate::builtins::streams::open_write(vm, s.as_bytes(), b"wb", fn_name, &None)
            else {
                return Zval::Bool(false);
            };
            let written = crate::builtins::streams::write_stream(vm, &mut stream, bytes, fn_name);
            crate::builtins::streams::close_owned_stream(vm, stream);
            Zval::Bool(written == Some(bytes.len()))
        }
        Some(z @ Zval::Resource(_)) => {
            if let Some(mut stream) = crate::resource::stream_of(vm, z) {
                match crate::builtins::streams::write_stream(vm, &mut stream, bytes, fn_name) {
                    Some(n) if n == bytes.len() => Zval::Bool(true),
                    _ => Zval::Bool(false),
                }
            } else {
                let type_name = z.type_name();
                vm.arg_type_error(
                    2,
                    &format!("must be a file name or a stream resource, {type_name} given"),
                );
                Zval::Null
            }
        }
        Some(other) => {
            let type_name = other.type_name();
            vm.arg_type_error(
                2,
                &format!("must be a file name or a stream resource, {type_name} given"),
            );
            Zval::Null
        }
    }
}

fn output_image_with_ctx<F>(
    vm: &mut Vm,
    im: *mut gdImage,
    file_arg: Option<&Zval>,
    fn_name: &str,
    writer: F,
) -> Zval
where
    F: FnOnce(*mut gdImage, *mut gdIOCtx),
{
    if !check_output_target(vm, file_arg) {
        return Zval::Null;
    }
    let ctx = unsafe { gdNewDynamicCtx(2048, std::ptr::null_mut()) };
    if ctx.is_null() {
        return Zval::Bool(false);
    }
    writer(im, ctx);
    let mut size: c_int = 0;
    let data = unsafe { gdDPExtractData(ctx, &mut size) };
    unsafe {
        if let Some(free_fn) = (*ctx).gd_free {
            free_fn(ctx);
        }
    }
    if data.is_null() || size <= 0 {
        return Zval::Bool(false);
    }
    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
    let res = write_image_bytes(vm, file_arg, slice, fn_name);
    unsafe {
        libc::free(data);
    }
    res
}

fn read_image_from_bytes<F>(
    vm: &mut Vm,
    bytes: &[u8],
    source_desc: Option<&str>,
    fn_name: &str,
    format_name: &str,
    reader: F,
) -> Zval
where
    F: FnOnce(*mut gdIOCtx) -> *mut gdImage,
{
    let in_ctx =
        unsafe { gdNewDynamicCtxEx(bytes.len() as c_int, bytes.as_ptr() as *mut c_void, 0) };
    if in_ctx.is_null() {
        return Zval::Bool(false);
    }
    let im = reader(in_ctx);
    unsafe {
        if let Some(free_fn) = (*in_ctx).gd_free {
            free_fn(in_ctx);
        }
    }
    // libgd's own diagnostics come before PHP's "not a valid ... file"
    flush_gd_errors(vm);
    if im.is_null() {
        if let Some(src) = source_desc {
            vm.warn(format!(
                "{fn_name}(): \"{src}\" is not a valid {format_name} file"
            ));
        } else {
            vm.warn(format!(
                "{fn_name}(): Passed data is not in \"{format_name}\" format"
            ));
        }
        return Zval::Bool(false);
    }
    wrap_image(vm, im)
}

fn read_image_file<F>(
    vm: &mut Vm,
    args: &CallArgs,
    fn_name: &str,
    format_name: &str,
    reader: F,
) -> Zval
where
    F: FnOnce(*mut gdIOCtx) -> *mut gdImage,
{
    let file_arg = arg(args, 0);
    let Zval::Str(ref s) = file_arg else {
        vm.arg_type_error(1, "string");
        return Zval::Null;
    };
    if s.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let filename_lossy = String::from_utf8_lossy(s.as_bytes());
    let Some(bytes) = crate::builtins::streams::open_for_read(vm, s.as_bytes(), fn_name) else {
        return Zval::Bool(false);
    };
    read_image_from_bytes(
        vm,
        &bytes,
        Some(&filename_lossy),
        fn_name,
        format_name,
        reader,
    )
}

fn is_avif_data(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    if &data[4..8] == b"ftyp" {
        let brand = &data[8..12];
        if brand == b"avif" || brand == b"avis" {
            return true;
        }
        let mut i = 16;
        while i + 4 <= data.len() && i < 64 {
            if &data[i..i + 4] == b"avif" {
                return true;
            }
            i += 4;
        }
    }
    false
}

fn imagepng(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let quality = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let q = crate::vm::ops::to_long(&arg(args, 2));
        if !(-1..=9).contains(&q) {
            vm.arg_value_error(3, "must be between -1 and 9");
            return Zval::Null;
        }
        q as c_int
    } else {
        -1
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagepng", |im, ctx| unsafe {
        gdImagePngCtxEx(im, ctx, quality);
    })
}

fn imagejpeg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let quality = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let q = crate::vm::ops::to_long(&arg(args, 2));
        if !(-1..=100).contains(&q) {
            vm.arg_value_error(3, "must be at between -1 and 100");
            return Zval::Null;
        }
        q as c_int
    } else {
        -1
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagejpeg", |im, ctx| unsafe {
        gdImageJpegCtx(im, ctx, quality);
    })
}

fn imagegif(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagegif", |im, ctx| unsafe {
        gdImageGifCtx(im, ctx);
    })
}

fn imagewebp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let quality = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let q = crate::vm::ops::to_long(&arg(args, 2));
        if q < -1 {
            vm.arg_value_error(3, "must be greater than or equal to -1");
            return Zval::Null;
        }
        q as c_int
    } else {
        -1
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagewebp", |im, ctx| unsafe {
        gdImageWebpCtx(im, ctx, quality);
    })
}

fn imageavif(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let quality = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let q = crate::vm::ops::to_long(&arg(args, 2));
        if !(-1..=100).contains(&q) {
            vm.arg_value_error(3, "must be between -1 and 100");
            return Zval::Null;
        }
        q as c_int
    } else {
        -1
    };
    let speed = if has_arg(args, 3) && !arg(args, 3).is_null() {
        let s = crate::vm::ops::to_long(&arg(args, 3));
        if !(-1..=10).contains(&s) {
            vm.arg_value_error(4, "must be between -1 and 10");
            return Zval::Null;
        }
        if s == -1 { 6 } else { s as c_int }
    } else {
        6
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imageavif", |im, ctx| unsafe {
        gdImageAvifCtx(im, ctx, quality, speed);
    })
}

fn imagebmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let compressed = if has_arg(args, 2) && !arg(args, 2).is_null() {
        if crate::vm::ops::truthy(&arg(args, 2)) {
            1
        } else {
            0
        }
    } else {
        1
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagebmp", |im, ctx| unsafe {
        gdImageBmpCtx(im, ctx, compressed);
    })
}

fn imagewbmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let fg = if has_arg(args, 2) && !arg(args, 2).is_null() {
        crate::vm::ops::to_long(&arg(args, 2)) as c_int
    } else {
        let colors_total = unsafe { (*im).colors_total };
        let mut found = colors_total;
        for i in 0..colors_total {
            unsafe {
                if (*im).red[i as usize] == 0
                    && (*im).green[i as usize] == 0
                    && (*im).blue[i as usize] == 0
                {
                    found = i;
                    break;
                }
            }
        }
        found
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagewbmp", |im, ctx| unsafe {
        gdImageWBMPCtx(im, fg, ctx);
    })
}

fn imagexbm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        let Zval::Str(ref s) = arg(args, 1) else {
            vm.arg_type_error(2, "string");
            return Zval::Null;
        };
        if s.contains(&0) {
            vm.arg_value_error(2, "must not contain any null bytes");
            return Zval::Null;
        }
        Some(s.clone())
    } else {
        None
    };

    let fg = if has_arg(args, 2) && !arg(args, 2).is_null() {
        crate::vm::ops::to_long(&arg(args, 2)) as c_int
    } else {
        let colors_total = unsafe { (*im).colors_total };
        let mut found = colors_total;
        for i in 0..colors_total {
            unsafe {
                if (*im).red[i as usize] == 0
                    && (*im).green[i as usize] == 0
                    && (*im).blue[i as usize] == 0
                {
                    found = i;
                    break;
                }
            }
        }
        found
    };

    let ctx = unsafe { gdNewDynamicCtx(2048, std::ptr::null_mut()) };
    if ctx.is_null() {
        return Zval::Bool(false);
    }

    let file_c_str = match &file_arg {
        Some(s) => CString::new(s.as_bytes()).unwrap_or_default(),
        None => CString::new("").unwrap(),
    };

    unsafe {
        gdImageXbmCtx(im, file_c_str.as_ptr() as *const c_char, fg, ctx);
    }

    let mut size: c_int = 0;
    let data = unsafe { gdDPExtractData(ctx, &mut size) };
    unsafe {
        if let Some(free_fn) = (*ctx).gd_free {
            free_fn(ctx);
        }
    }

    if data.is_null() || size <= 0 {
        return Zval::Bool(false);
    }

    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
    // gdImageXbmCtx only formats the bytes here; the write goes through the
    // stream layer like every other encoder, so a relative name follows the
    // script's cwd and `chdir()` (php_stream_open_wrapper in gd.c:1847).
    let target = file_arg.as_ref().map(|s| Zval::Str(s.clone()));
    let res = write_image_bytes(vm, target.as_ref(), slice, "imagexbm");
    unsafe {
        libc::free(data);
    }
    res
}

/// libc `open` bypasses the wrapper layer, so a relative name has to be
/// resolved against the script's cwd first.
fn absolute_path(vm: &Vm, path: &[u8]) -> Vec<u8> {
    if path.starts_with(b"/") {
        return path.to_vec();
    }
    let mut full = vm.cwd.as_bytes().to_vec();
    if !full.ends_with(b"/") {
        full.push(b'/');
    }
    full.extend_from_slice(path);
    full
}

fn imagegd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        let Zval::Str(ref s) = arg(args, 1) else {
            vm.arg_type_error(2, "string");
            return Zval::Null;
        };
        if s.contains(&0) {
            vm.arg_value_error(2, "must not contain any null bytes");
            return Zval::Null;
        }
        Some(s.clone())
    } else {
        None
    };

    if let Some(s) = file_arg {
        let path_lossy = String::from_utf8_lossy(s.as_bytes());
        let full = absolute_path(vm, s.as_bytes());
        let Ok(c_path) = CString::new(full) else {
            return Zval::Bool(false);
        };
        let fp = unsafe { libc::fopen(c_path.as_ptr(), c"wb".as_ptr()) };
        if fp.is_null() {
            vm.warn(format!(
                "imagegd(): Unable to open \"{path_lossy}\" for writing"
            ));
            return Zval::Bool(false);
        }
        unsafe {
            gdImageGd(im, fp);
            libc::fclose(fp);
        }
        Zval::Bool(true)
    } else {
        let mut size: c_int = 0;
        let ptr = unsafe { gdImageGdPtr(im, &mut size) };
        if !ptr.is_null() && size > 0 {
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, size as usize) };
            vm.output_write(slice);
            unsafe {
                libc::free(ptr);
            }
        }
        Zval::Bool(true)
    }
}

fn imagegd2(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        let Zval::Str(ref s) = arg(args, 1) else {
            vm.arg_type_error(2, "string");
            return Zval::Null;
        };
        if s.contains(&0) {
            vm.arg_value_error(2, "must not contain any null bytes");
            return Zval::Null;
        }
        Some(s.clone())
    } else {
        None
    };
    let chunk_size = if has_arg(args, 2) && !arg(args, 2).is_null() {
        let cs = crate::vm::ops::to_long(&arg(args, 2));
        if cs < i32::MIN as i64 || cs > i32::MAX as i64 {
            vm.warn(format!(
                "imagegd2(): Argument #3 ($chunk_size) must be between {} and {}",
                i32::MIN,
                i32::MAX
            ));
            return Zval::Bool(false);
        }
        if cs == -1 { 128 } else { cs as c_int }
    } else {
        128
    };
    let mode = if has_arg(args, 3) && !arg(args, 3).is_null() {
        crate::vm::ops::to_long(&arg(args, 3)) as c_int
    } else {
        1 // IMG_GD2_RAW
    };

    if let Some(s) = file_arg {
        let path_lossy = String::from_utf8_lossy(s.as_bytes());
        let full = absolute_path(vm, s.as_bytes());
        let Ok(c_path) = CString::new(full) else {
            return Zval::Bool(false);
        };
        let fp = unsafe { libc::fopen(c_path.as_ptr(), c"wb".as_ptr()) };
        if fp.is_null() {
            vm.warn(format!(
                "imagegd2(): Unable to open \"{path_lossy}\" for writing"
            ));
            return Zval::Bool(false);
        }
        unsafe {
            gdImageGd2(im, fp, chunk_size, mode);
            libc::fclose(fp);
        }
        Zval::Bool(true)
    } else {
        let mut size: c_int = 0;
        let ptr = unsafe { gdImageGd2Ptr(im, chunk_size, mode, &mut size) };
        if !ptr.is_null() && size > 0 {
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, size as usize) };
            vm.output_write(slice);
            unsafe {
                libc::free(ptr);
            }
        }
        Zval::Bool(true)
    }
}

fn imagecreatefromstring(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data_arg = arg(args, 0);
    let Zval::Str(ref s) = data_arg else {
        vm.arg_type_error(1, "string");
        return Zval::Null;
    };
    let data = s.as_bytes();
    if data.len() > std::os::raw::c_int::MAX as usize {
        vm.arg_value_error(1, "is too long");
        return Zval::Null;
    }
    if data.len() < 12 {
        vm.warn("imagecreatefromstring(): Data is not in a recognized format");
        return Zval::Bool(false);
    }
    let res = if data.starts_with(b"gd2") {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "GD2",
            |ctx| unsafe { gdImageCreateFromGd2Ctx(ctx) },
        )
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "JPEG",
            |ctx| unsafe { gdImageCreateFromJpegCtx(ctx) },
        )
    } else if data.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "PNG",
            |ctx| unsafe { gdImageCreateFromPngCtx(ctx) },
        )
    } else if data.starts_with(b"GIF") {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "GIF",
            |ctx| unsafe { gdImageCreateFromGifCtx(ctx) },
        )
    } else if data.starts_with(b"BM") {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "BMP",
            |ctx| unsafe { gdImageCreateFromBmpCtx(ctx) },
        )
    } else if data.starts_with(b"RIFF") && data.len() >= 12 && &data[8..12] == b"WEBP" {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "WEBP",
            |ctx| unsafe { gdImageCreateFromWebpCtx(ctx) },
        )
    } else if is_avif_data(data) {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "AVIF",
            |ctx| unsafe { gdImageCreateFromAvifCtx(ctx) },
        )
    } else if data[0] == 0 {
        read_image_from_bytes(
            vm,
            data,
            None,
            "imagecreatefromstring",
            "WBMP",
            |ctx| unsafe { gdImageCreateFromWBMPCtx(ctx) },
        )
    } else {
        vm.warn("imagecreatefromstring(): Data is not in a recognized format");
        return Zval::Bool(false);
    };

    if matches!(res, Zval::Bool(false)) {
        vm.warn("imagecreatefromstring(): Couldn't create GD Image Stream out of Data");
    }
    res
}

fn imagecreatefrompng(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefrompng", "PNG", |ctx| unsafe {
        gdImageCreateFromPngCtx(ctx)
    })
}

fn imagecreatefromjpeg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromjpeg", "JPEG", |ctx| unsafe {
        gdImageCreateFromJpegCtx(ctx)
    })
}

fn imagecreatefromgif(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromgif", "GIF", |ctx| unsafe {
        gdImageCreateFromGifCtx(ctx)
    })
}

fn imagecreatefromwebp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromwebp", "WEBP", |ctx| unsafe {
        gdImageCreateFromWebpCtx(ctx)
    })
}

fn imagecreatefromavif(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromavif", "AVIF", |ctx| unsafe {
        gdImageCreateFromAvifCtx(ctx)
    })
}

fn imagecreatefrombmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefrombmp", "BMP", |ctx| unsafe {
        gdImageCreateFromBmpCtx(ctx)
    })
}

fn imagecreatefromtga(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromtga", "TGA", |ctx| unsafe {
        gdImageCreateFromTgaCtx(ctx)
    })
}

fn imagecreatefromwbmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromwbmp", "WBMP", |ctx| unsafe {
        gdImageCreateFromWBMPCtx(ctx)
    })
}

fn imagecreatefromxbm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file_arg = arg(args, 0);
    let Zval::Str(ref s) = file_arg else {
        vm.arg_type_error(1, "string");
        return Zval::Null;
    };
    if s.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let filename_lossy = String::from_utf8_lossy(s.as_bytes());
    // libc's fopen ignores the VM's cwd, so a relative name must be resolved
    // against it first (`absolute_path`); every other decoder already read
    // through the stream layer.
    let full = absolute_path(vm, s.as_bytes());
    let Ok(c_path) = CString::new(full) else {
        return Zval::Bool(false);
    };
    let fp = unsafe { libc::fopen(c_path.as_ptr(), c"rb".as_ptr()) };
    if fp.is_null() {
        vm.warn(format!(
            "imagecreatefromxbm({filename_lossy}): Failed to open stream: No such file or directory"
        ));
        return Zval::Bool(false);
    }
    let im = unsafe { gdImageCreateFromXbm(fp) };
    unsafe {
        libc::fclose(fp);
    }
    flush_gd_errors(vm);
    if im.is_null() {
        vm.warn(format!(
            "imagecreatefromxbm(): \"{filename_lossy}\" is not a valid XBM file"
        ));
        return Zval::Bool(false);
    }
    wrap_image(vm, im)
}

fn imagecreatefromgd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromgd", "GD", |ctx| unsafe {
        gdImageCreateFromGdCtx(ctx)
    })
}

fn imagecreatefromgd2(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    read_image_file(vm, args, "imagecreatefromgd2", "GD2", |ctx| unsafe {
        gdImageCreateFromGd2Ctx(ctx)
    })
}

fn imagecreatefromgd2part(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let srcx = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let srcy = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let width = crate::vm::ops::to_long(&arg(args, 3));
    let height = crate::vm::ops::to_long(&arg(args, 4));
    if width < 1 {
        vm.arg_value_error(4, "must be greater than or equal to 1");
        return Zval::Null;
    }
    if height < 1 {
        vm.arg_value_error(5, "must be greater than or equal to 1");
        return Zval::Null;
    }
    read_image_file(vm, args, "imagecreatefromgd2part", "GD2", |ctx| unsafe {
        gdImageCreateFromGd2PartCtx(ctx, srcx, srcy, width as c_int, height as c_int)
    })
}

fn imagecopy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let dx = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let dy = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let sx = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let sy = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let sw = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let sh = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    unsafe { gdImageCopy(dst, src, dx, dy, sx, sy, sw, sh) };
    Zval::Bool(true)
}

fn imagecopymerge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let dx = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let dy = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let sx = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let sy = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let sw = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let sh = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    let pct = crate::vm::ops::to_long(&arg(args, 8)) as c_int;
    unsafe { gdImageCopyMerge(dst, src, dx, dy, sx, sy, sw, sh, pct) };
    Zval::Bool(true)
}

fn imagecopymergegray(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let dx = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let dy = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let sx = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let sy = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let sw = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let sh = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    let pct = crate::vm::ops::to_long(&arg(args, 8)) as c_int;
    unsafe { gdImageCopyMergeGray(dst, src, dx, dy, sx, sy, sw, sh, pct) };
    Zval::Bool(true)
}

fn imagecopyresized(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let dx = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let dy = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let sx = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let sy = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let dw = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let dh = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    let sw = crate::vm::ops::to_long(&arg(args, 8)) as c_int;
    let sh = crate::vm::ops::to_long(&arg(args, 9)) as c_int;
    if dw <= 0 {
        vm.arg_value_error(7, "must be greater than 0");
        return Zval::Null;
    }
    if dh <= 0 {
        vm.arg_value_error(8, "must be greater than 0");
        return Zval::Null;
    }
    if sw <= 0 {
        vm.arg_value_error(9, "must be greater than 0");
        return Zval::Null;
    }
    if sh <= 0 {
        vm.arg_value_error(10, "must be greater than 0");
        return Zval::Null;
    }
    unsafe { gdImageCopyResized(dst, src, dx, dy, sx, sy, dw, dh, sw, sh) };
    Zval::Bool(true)
}

fn imagecopyresampled(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let dx = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let dy = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let sx = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
    let sy = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let dw = crate::vm::ops::to_long(&arg(args, 6)) as c_int;
    let dh = crate::vm::ops::to_long(&arg(args, 7)) as c_int;
    let sw = crate::vm::ops::to_long(&arg(args, 8)) as c_int;
    let sh = crate::vm::ops::to_long(&arg(args, 9)) as c_int;
    unsafe { gdImageCopyResampled(dst, src, dx, dy, sx, sy, dw, dh, sw, sh) };
    Zval::Bool(true)
}

fn imagerotate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(src) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let degrees = crate::vm::ops::to_double(&arg(args, 1));
    let color = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let lo = (i32::MIN / 100) as f64;
    let hi = (i32::MAX / 100) as f64;
    if degrees < lo || degrees > hi {
        vm.arg_value_error(
            2,
            &format!("must be between {} and {}", i32::MIN / 100, i32::MAX / 100),
        );
        return Zval::Null;
    }
    let dst = unsafe { gdImageRotateInterpolated(src, degrees as f32, color) };
    if dst.is_null() {
        return Zval::Bool(false);
    }
    wrap_image(vm, dst)
}

fn rect_from_array(vm: &mut Vm, val: &Zval, argno: usize) -> Option<gdRect> {
    let Zval::Arr(arr) = val else {
        vm.arg_type_error(argno, "array");
        return None;
    };
    let mut get = |key: &str, item: &str| -> Option<c_int> {
        match arr.get_str(key.as_bytes()) {
            Some(z) => Some(crate::vm::ops::to_long(&z) as c_int),
            None => {
                vm.arg_value_error(argno, &format!("must have a \"{item}\" key"));
                None
            }
        }
    };
    let x = get("x", "x")?;
    let y = get("y", "y")?;
    let width = get("width", "width")?;
    let height = get("height", "height")?;
    Some(gdRect {
        x,
        y,
        width,
        height,
    })
}

fn imagecrop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let rect_zval = arg(args, 1);
    let Some(rect) = rect_from_array(vm, &rect_zval, 2) else {
        return Zval::Null;
    };
    if rect.width > 0 && rect.x > i32::MAX - rect.width {
        vm.arg_value_error(2, "overflow with \"x\" and \"width\" keys");
        return Zval::Null;
    }
    if rect.width < 0 && rect.x < i32::MIN - rect.width {
        vm.arg_value_error(2, "underflow with \"x\" and \"width\" keys");
        return Zval::Null;
    }
    if rect.height > 0 && rect.y > i32::MAX - rect.height {
        vm.arg_value_error(2, "overflow with \"y\" and \"height\" keys");
        return Zval::Null;
    }
    if rect.height < 0 && rect.y < i32::MIN - rect.height {
        vm.arg_value_error(2, "underflow with \"y\" and \"height\" keys");
        return Zval::Null;
    }
    let dst = unsafe { gdImageCrop(im, &rect) };
    if dst.is_null() {
        return Zval::Bool(false);
    }
    wrap_image(vm, dst)
}

fn imagecropauto(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mode = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let threshold = if has_arg(args, 2) {
        crate::vm::ops::to_double(&arg(args, 2))
    } else {
        0.5
    };
    let color = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        -1
    };
    let dst = match mode {
        0..=4 => unsafe { gdImageCropAuto(im, mode as c_uint) },
        5 => {
            let colors_total = unsafe { (*im).colors_total } as i64;
            let is_tc = unsafe { (*im).true_color != 0 };
            if color < 0 || (!is_tc && color >= colors_total) {
                vm.arg_value_error(
                    4,
                    "must be greater than or equal to 0 when using the threshold mode",
                );
                return Zval::Null;
            }
            unsafe { gdImageCropThreshold(im, color as c_uint, threshold as f32) }
        }
        _ => {
            vm.arg_value_error(2, "must be a valid mode");
            return Zval::Null;
        }
    };
    if dst.is_null() {
        return Zval::Bool(false);
    }
    wrap_image(vm, dst)
}

fn imagescale(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mut w = crate::vm::ops::to_long(&arg(args, 1));
    let mut h = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        -1
    };
    let method = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        3 // IMG_BILINEAR_FIXED
    };
    if !(0..30).contains(&method) {
        vm.arg_value_error(4, "must be one of the GD_* constants");
        return Zval::Null;
    }
    if h < 0 && w < 0 {
        vm.throw_error(
            "ValueError",
            "Argument #2 ($width) and argument #3 ($height) cannot be both negative",
        );
        return Zval::Null;
    }
    let (sx, sy) = unsafe { ((*im).sx as i64, (*im).sy as i64) };
    if h < 0 || w < 0 {
        if sx != 0 && h < 0 {
            if w > i64::MAX / sy {
                vm.arg_value_error(
                    2,
                    &format!("must be less than or equal to {}", i64::MAX / sy),
                );
                return Zval::Null;
            }
            h = w * sy / sx;
        }
        if sy != 0 && w < 0 {
            if h > i64::MAX / sx {
                vm.arg_value_error(
                    3,
                    &format!("must be less than or equal to {}", i64::MAX / sx),
                );
                return Zval::Null;
            }
            w = h * sx / sy;
        }
    }
    if w <= 0 || w > i32::MAX as i64 {
        vm.arg_value_error(2, &format!("must be between 1 and {}", i32::MAX));
        return Zval::Null;
    }
    if h <= 0 || h > i32::MAX as i64 {
        vm.arg_value_error(3, &format!("must be between 1 and {}", i32::MAX));
        return Zval::Null;
    }
    let old_method = unsafe { (*im).interpolation_id };
    let dst = unsafe {
        if gdImageSetInterpolationMethod(im, method as c_int) != 0 {
            gdImageScale(im, w as c_uint, h as c_uint)
        } else {
            std::ptr::null_mut()
        }
    };
    unsafe { gdImageSetInterpolationMethod(im, old_method) };
    if dst.is_null() {
        return Zval::Bool(false);
    }
    wrap_image(vm, dst)
}

fn imageflip(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mode = crate::vm::ops::to_long(&arg(args, 1));
    unsafe {
        match mode {
            2 => gdImageFlipVertical(im),
            1 => gdImageFlipHorizontal(im),
            3 => gdImageFlipBoth(im),
            _ => {
                vm.arg_value_error(
                    2,
                    "must be one of IMG_FLIP_VERTICAL, IMG_FLIP_HORIZONTAL, or IMG_FLIP_BOTH",
                );
                return Zval::Null;
            }
        }
    }
    Zval::Bool(true)
}

fn imagefilter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // WRONG_PARAM_COUNT rather than ZPP's arity message (gd.c:3637)
    if args.len() < 2 || args.len() > 6 {
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "Wrong parameter count for {0}()",
                vm.current_function_name()
            ),
        );
        return Zval::Null;
    }
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let filter = crate::vm::ops::to_long(&arg(args, 1));
    if !(0..=12).contains(&filter) {
        vm.arg_value_error(2, "must be one of the IMG_FILTER_* filter constants");
        return Zval::Null;
    }
    macro_rules! need {
        ($n:expr) => {
            if args.len() < $n {
                vm.throw_error(
                    "ArgumentCountError",
                    format!(
                        "imagefilter() expects exactly {} arguments, {} given",
                        $n,
                        args.len().saturating_sub(1) + 1
                    ),
                );
                return Zval::Null;
            }
        };
    }
    let res = unsafe {
        match filter {
            0 => gdImageNegate(im),
            1 => gdImageGrayScale(im),
            2 => {
                need!(3);
                gdImageBrightness(im, crate::vm::ops::to_long(&arg(args, 2)) as c_int)
            }
            3 => {
                need!(3);
                gdImageContrast(im, crate::vm::ops::to_long(&arg(args, 2)) as f64)
            }
            4 => {
                need!(5);
                let r = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
                let g = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
                let b = crate::vm::ops::to_long(&arg(args, 4)) as c_int;
                let a = if has_arg(args, 5) {
                    crate::vm::ops::to_long(&arg(args, 5)) as c_int
                } else {
                    0
                };
                gdImageColor(im, r, g, b, a)
            }
            5 => gdImageEdgeDetectQuick(im),
            6 => gdImageEmboss(im),
            7 => gdImageGaussianBlur(im),
            8 => gdImageSelectiveBlur(im),
            9 => gdImageMeanRemoval(im),
            10 => {
                need!(3);
                gdImageSmooth(im, crate::vm::ops::to_double(&arg(args, 2)) as f32)
            }
            11 => {
                need!(3);
                let block = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
                let mode = if has_arg(args, 3) {
                    if crate::vm::ops::truthy(&arg(args, 3)) {
                        1
                    } else {
                        0
                    }
                } else {
                    0
                };
                gdImagePixelate(im, block, mode)
            }
            _ => {
                need!(4);
                let sub = crate::vm::ops::to_long(&arg(args, 2));
                let plus = crate::vm::ops::to_long(&arg(args, 3));
                if sub < 0 || sub > i32::MAX as i64 {
                    vm.arg_value_error(3, &format!("must be between 0 and {}", i32::MAX));
                    return Zval::Null;
                }
                if plus < 0 || plus > i32::MAX as i64 {
                    vm.arg_value_error(4, &format!("must be between 0 and {}", i32::MAX));
                    return Zval::Null;
                }
                if has_arg(args, 4) {
                    if let Zval::Arr(ref colors) = arg(args, 4) {
                        if colors.is_empty() {
                            gdImageScatter(im, sub as c_int, plus as c_int)
                        } else {
                            let mut vals: Vec<c_int> = Vec::with_capacity(colors.len());
                            for (_, z) in colors.iter() {
                                vals.push(crate::vm::ops::to_long(&z) as c_int);
                            }
                            gdImageScatterColor(
                                im,
                                sub as c_int,
                                plus as c_int,
                                vals.as_mut_ptr(),
                                vals.len() as c_int,
                            )
                        }
                    } else {
                        gdImageScatter(im, sub as c_int, plus as c_int)
                    }
                } else {
                    gdImageScatter(im, sub as c_int, plus as c_int)
                }
            }
        }
    };
    Zval::Bool(res == 1)
}

fn imageconvolution(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let matrix_zval = arg(args, 1);
    let Zval::Arr(ref m) = matrix_zval else {
        vm.arg_type_error(2, "array");
        return Zval::Null;
    };
    let div = crate::vm::ops::to_double(&arg(args, 2));
    let offset = crate::vm::ops::to_double(&arg(args, 3));
    if m.len() != 3 {
        vm.arg_value_error(2, "must be a 3x3 array");
        return Zval::Null;
    }
    let mut matrix = [[0f32; 3]; 3];
    for (i, matrix_row) in matrix.iter_mut().enumerate() {
        // a row that is not an array is skipped silently (gd.c:3675)
        if let Some(Zval::Arr(row)) = m.get_int(i as i64).map(|z| z.deref().clone()) {
            if row.len() != 3 {
                vm.arg_value_error(
                    2,
                    &format!(
                        "must be a 3x3 array, matrix[{}] only has {} elements",
                        i,
                        row.len()
                    ),
                );
                return Zval::Null;
            }
            for (j, cell) in matrix_row.iter_mut().enumerate() {
                match row.get_int(j as i64) {
                    Some(v) => *cell = crate::vm::ops::to_double(&v) as f32,
                    None => {
                        vm.arg_value_error(
                            2,
                            &format!(
                                "must be a 3x3 array, matrix[{}][{}] cannot be found (missing integer key)",
                                i, j
                            ),
                        );
                        return Zval::Null;
                    }
                }
            }
        }
    }
    if !div.is_finite() {
        vm.arg_value_error(3, "must be finite");
        return Zval::Null;
    }
    if div as f32 == 0.0 {
        vm.arg_value_error(3, "must not be 0");
        return Zval::Null;
    }
    if !offset.is_finite() {
        vm.arg_value_error(4, "must be finite");
        return Zval::Null;
    }
    let res = unsafe { gdImageConvolution(im, matrix.as_ptr(), div as f32, offset as f32) };
    Zval::Bool(res == 1)
}

fn imageaffine(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(src) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let affine_zval = arg(args, 1);
    let Zval::Arr(ref aff) = affine_zval else {
        vm.arg_type_error(2, "array");
        return Zval::Null;
    };
    if aff.len() != 6 {
        vm.arg_value_error(2, "must have 6 elements");
        return Zval::Null;
    }
    let mut affine = [0f64; 6];
    for (i, cell) in affine.iter_mut().enumerate() {
        match aff.get_int(i as i64).map(|z| z.deref().clone()) {
            Some(z @ (Zval::Long(_) | Zval::Double(_) | Zval::Str(_))) => {
                let v = crate::vm::ops::to_double(&z);
                if v < i32::MIN as f64 || v > i32::MAX as f64 {
                    vm.arg_value_error(
                        2,
                        &format!(
                            "element {} must be between {} and {}",
                            i,
                            i32::MIN,
                            i32::MAX
                        ),
                    );
                    return Zval::Null;
                }
                *cell = v;
            }
            _ => {
                vm.arg_type_error(2, &format!("contains invalid type for element {}", i));
                return Zval::Null;
            }
        }
    }
    let mut rect;
    let mut rect_ptr: *mut gdRect = std::ptr::null_mut();
    if has_arg(args, 2) && !arg(args, 2).is_null() {
        let clip = arg(args, 2);
        let Some(r) = rect_from_array(vm, &clip, 3) else {
            return Zval::Null;
        };
        rect = r;
        rect_ptr = &mut rect;
    }
    let mut dst: *mut gdImage = std::ptr::null_mut();
    let ok = unsafe { gdTransformAffineGetImage(&mut dst, src, rect_ptr, affine.as_ptr()) };
    if ok != 1 || dst.is_null() {
        return Zval::Bool(false);
    }
    wrap_image(vm, dst)
}

fn imageaffinematrixget(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ty = crate::vm::ops::to_long(&arg(args, 0));
    let options = arg(args, 1);
    let mut affine = [0f64; 6];

    let res = match ty {
        0 | 1 => {
            let Zval::Arr(ref o) = options else {
                vm.arg_type_error(2, "must be of type array when using translate or scale");
                return Zval::Null;
            };
            let x = match o.get_str(b"x").map(|z| z.deref().clone()) {
                Some(z) => vm.to_double_cast(&z),
                None => {
                    vm.arg_value_error(2, "must have an \"x\" key");
                    return Zval::Null;
                }
            };
            let y = match o.get_str(b"y").map(|z| z.deref().clone()) {
                Some(z) => vm.to_double_cast(&z),
                None => {
                    vm.arg_value_error(2, "must have a \"y\" key");
                    return Zval::Null;
                }
            };
            unsafe {
                if ty == 0 {
                    gdAffineTranslate(affine.as_mut_ptr(), x, y)
                } else {
                    gdAffineScale(affine.as_mut_ptr(), x, y)
                }
            }
        }
        2..=4 => {
            let angle = vm.to_double_cast(&options.deref().clone());
            unsafe {
                match ty {
                    3 => gdAffineShearHorizontal(affine.as_mut_ptr(), angle),
                    4 => gdAffineShearVertical(affine.as_mut_ptr(), angle),
                    _ => gdAffineRotate(affine.as_mut_ptr(), angle),
                }
            }
        }
        _ => {
            vm.arg_value_error(1, "must be a valid element type");
            return Zval::Null;
        }
    };
    if res == 0 {
        return Zval::Bool(false);
    }
    let mut arr = ZArray::new();
    for v in affine {
        arr.push(Zval::Double(v));
    }
    Zval::arr(arr)
}

fn matrix_from_array(vm: &mut Vm, val: &Zval, argno: usize) -> Option<[f64; 6]> {
    let Zval::Arr(a) = val else {
        vm.arg_type_error(argno, "array");
        return None;
    };
    if a.len() != 6 {
        vm.arg_value_error(argno, "must have 6 elements");
        return None;
    }
    let mut m = [0f64; 6];
    for (i, cell) in m.iter_mut().enumerate() {
        // zend_hash_index_find_deref: a reference element resolves to its value
        match a.get_int(i as i64).map(|z| z.deref().clone()) {
            Some(z @ (Zval::Long(_) | Zval::Double(_) | Zval::Str(_))) => {
                *cell = crate::vm::ops::to_double(&z)
            }
            _ => {
                vm.arg_type_error(argno, &format!("contains invalid type for element {}", i));
                return None;
            }
        }
    }
    Some(m)
}

fn imageaffinematrixconcat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let m1_zval = arg(args, 0);
    let m2_zval = arg(args, 1);
    let Some(m1) = matrix_from_array(vm, &m1_zval, 1) else {
        return Zval::Null;
    };
    let Some(m2) = matrix_from_array(vm, &m2_zval, 2) else {
        return Zval::Null;
    };
    let mut mr = [0f64; 6];
    let ok = unsafe { gdAffineConcat(mr.as_mut_ptr(), m1.as_ptr(), m2.as_ptr()) };
    if ok == 0 {
        return Zval::Bool(false);
    }
    let mut arr = ZArray::new();
    for v in mr {
        arr.push(Zval::Double(v));
    }
    Zval::arr(arr)
}

fn imagegetinterpolation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { (*im).interpolation_id as i64 })
}

fn imagesetinterpolation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mut method = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        3
    };
    if method == -1 {
        method = 3;
    }
    Zval::Bool(unsafe { gdImageSetInterpolationMethod(im, method as c_int) != 0 })
}

/// `php_gdimagecharup`: gd 1.2 bug workaround for rotated characters.
unsafe fn gdimagecharup(
    im: *mut gdImage,
    f: *mut gdFont,
    x: c_int,
    y: c_int,
    c: c_int,
    color: c_int,
) {
    unsafe {
        if c < (*f).offset || c >= (*f).offset + (*f).nchars {
            return;
        }
        let fline = (c - (*f).offset) * (*f).h * (*f).w;
        let mut cx = 0;
        let mut py = y;
        while py > y - (*f).w {
            let mut cy = 0;
            let mut px = x;
            while px < x + (*f).h {
                if *(*f).data.add((fline + cy * (*f).w + cx) as usize) != 0 {
                    gdImageSetPixel(im, px, py, color);
                }
                cy += 1;
                px += 1;
            }
            cx += 1;
            py -= 1;
        }
    }
}

fn imagefontwidth(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let font_arg = arg(args, 0);
    let Some(f) = find_font(vm, &font_arg, 1) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { (*f).w as i64 })
}

fn imagefontheight(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let font_arg = arg(args, 0);
    let Some(f) = find_font(vm, &font_arg, 1) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { (*f).h as i64 })
}

fn helper_imagechar(vm: &mut Vm, args: &mut CallArgs, mode: i32) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let font_arg = arg(args, 1);
    let Some(font) = find_font(vm, &font_arg, 2) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    let c_arg = arg(args, 4);
    let Zval::Str(ref s) = c_arg else {
        vm.arg_type_error(5, "string");
        return Zval::Null;
    };
    let col = crate::vm::ops::to_long(&arg(args, 5)) as c_int;
    let bytes = s.as_bytes();

    unsafe {
        match mode {
            0 => gdImageChar(
                im,
                font,
                x,
                y,
                bytes.first().copied().unwrap_or(0) as c_int,
                col,
            ),
            1 => gdimagecharup(
                im,
                font,
                x,
                y,
                bytes.first().copied().unwrap_or(0) as c_int,
                col,
            ),
            2 => {
                // php_imagechar runs gdImageChar per byte through the C string
                let mut cur_x = x;
                for &b in bytes {
                    if b == 0 {
                        break;
                    }
                    gdImageChar(im, font, cur_x, y, b as c_int, col);
                    cur_x += (*font).w;
                }
            }
            _ => {
                let mut cur_y = y;
                for &b in bytes {
                    if b == 0 {
                        break;
                    }
                    gdImageCharUp(im, font, x, cur_y, b as c_int, col);
                    cur_y -= (*font).w;
                }
            }
        }
    }
    Zval::Bool(true)
}

fn imagechar(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagechar(vm, args, 0)
}

fn imagecharup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagechar(vm, args, 1)
}

fn imagestring(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagechar(vm, args, 2)
}

fn imagestringup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_imagechar(vm, args, 3)
}

fn imageloadfont(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file_arg = arg(args, 0);
    let Zval::Str(ref s) = file_arg else {
        vm.arg_type_error(1, "string");
        return Zval::Null;
    };
    if s.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let Some(bytes) = crate::builtins::streams::open_for_read(vm, s.as_bytes(), "imageloadfont")
    else {
        return Zval::Bool(false);
    };
    // header is nchars/offset/w/h as native ints; gd reads body after it
    const HDR: usize = 16;
    if bytes.len() < HDR {
        vm.warn("imageloadfont(): End of file while reading header");
        return Zval::Bool(false);
    }
    let rd = |o: usize| i32::from_ne_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    let mut nchars = rd(0);
    let offset = rd(4);
    let mut w = rd(8);
    let mut h = rd(12);
    let body_check = bytes.len() as i64 - HDR as i64;
    // `overflow2` (gd_compat.c:10): a non-positive factor or a product past
    // INT_MAX warns and reports failure
    let overflow2 = |vm: &mut Vm, a: i64, b: i64| -> bool {
        if a <= 0 || b <= 0 {
            vm.warn(
                "imageloadfont(): One parameter to a memory allocation multiplication is negative or zero, failing operation gracefully\n",
            );
            return true;
        }
        if a > i32::MAX as i64 / b {
            vm.warn(
                "imageloadfont(): Product of memory allocation multiplication would exceed INT_MAX, failing operation gracefully\n",
            );
            return true;
        }
        false
    };
    let mut invalid =
        overflow2(vm, nchars as i64, h as i64) || overflow2(vm, nchars as i64 * h as i64, w as i64);
    if !invalid && w as i64 * h as i64 * nchars as i64 != body_check {
        // the header may be big-endian; flipping it must make the sizes agree
        w = w.swap_bytes();
        h = h.swap_bytes();
        nchars = nchars.swap_bytes();
        invalid = overflow2(vm, nchars as i64, h as i64)
            || overflow2(vm, nchars as i64 * h as i64, w as i64);
        if !invalid && w as i64 * h as i64 * nchars as i64 != body_check {
            vm.warn("imageloadfont(): Error reading font");
            return Zval::Bool(false);
        }
    }
    if invalid {
        vm.warn("imageloadfont(): Error reading font, invalid font header");
        return Zval::Bool(false);
    }
    let n = (w as i64 * h as i64 * nchars as i64) as usize;
    if n == 0 || n > bytes.len() - HDR {
        vm.warn("imageloadfont(): Error reading font");
        return Zval::Bool(false);
    }
    let font = unsafe { libc::malloc(std::mem::size_of::<gdFont>()) as *mut gdFont };
    let data = unsafe { libc::malloc(n) as *mut c_char };
    if font.is_null() || data.is_null() {
        unsafe {
            libc::free(font as *mut c_void);
            libc::free(data as *mut c_void);
        }
        return Zval::Bool(false);
    }
    unsafe {
        (*font).nchars = nchars;
        (*font).offset = offset;
        (*font).w = w;
        (*font).h = h;
        (*font).data = data;
        std::ptr::copy_nonoverlapping(bytes[HDR..].as_ptr(), data.cast::<u8>(), n);
    }
    wrap_font(vm, font)
}

fn helper_fttext(vm: &mut Vm, args: &mut CallArgs, bbox: bool) -> Zval {
    let (im, base) = if bbox {
        (std::ptr::null_mut(), 0usize)
    } else {
        let Some(im) = get_image(vm, &arg(args, 0), 1) else {
            return Zval::Null;
        };
        (im, 1usize)
    };
    let size = crate::vm::ops::to_double(&arg(args, base));
    let angle_deg = crate::vm::ops::to_double(&arg(args, base + 1));
    let (x, y, col, font_idx, text_idx) = if bbox {
        (0, 0, -1, base + 2, base + 3)
    } else {
        (
            crate::vm::ops::to_long(&arg(args, base + 2)) as c_int,
            crate::vm::ops::to_long(&arg(args, base + 3)) as c_int,
            crate::vm::ops::to_long(&arg(args, base + 4)) as c_int,
            base + 5,
            base + 6,
        )
    };
    // FT_F26Dot6 is a signed long alias
    let lo = i64::MIN as f64 / 64.0;
    let hi = i64::MAX as f64 / 64.0;
    if size < lo || size > hi {
        vm.arg_value_error(
            2,
            &format!("must be between {} and {}", lo as i64, hi as i64),
        );
        return Zval::Null;
    }
    if !size.is_finite() {
        vm.arg_value_error(2, "must be finite");
        return Zval::Null;
    }
    let angle = angle_deg * (std::f64::consts::PI / 180.0);

    let font_arg = arg(args, font_idx);
    let Zval::Str(ref fontname) = font_arg else {
        vm.arg_type_error(font_idx + 1, "string");
        return Zval::Null;
    };
    let text_arg = arg(args, text_idx);
    let Zval::Str(ref text) = text_arg else {
        vm.arg_type_error(text_idx + 1, "string");
        return Zval::Null;
    };

    let font_c = CString::new(fontname.as_bytes()).unwrap_or_default();
    // gd's text argument is NUL-terminated: PHP passes the raw buffer too
    let text_bytes = &text.as_bytes()[..text
        .as_bytes()
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(text.as_bytes().len())];
    let text_c = CString::new(text_bytes).unwrap_or_default();

    let mut brect = [0 as c_int; 8];
    let ext_arg = args.len() > text_idx + 1;
    let mut strex = gdFTStringExtra {
        flags: 0,
        linespacing: 0.0,
        charmap: 0,
        hdpi: 0,
        vdpi: 0,
        xshow: std::ptr::null_mut(),
        fontpath: std::ptr::null_mut(),
    };
    if ext_arg
        && let Zval::Arr(ref opts) = arg(args, text_idx + 1)
        && let Some(v) = opts.get_str(b"linespacing")
    {
        strex.flags |= GD_FTEX_LINESPACE;
        strex.linespacing = crate::vm::ops::to_double(&v);
    }

    let error = unsafe {
        if ext_arg {
            gdImageStringFTEx(
                im,
                brect.as_mut_ptr(),
                col,
                font_c.as_ptr(),
                size,
                angle,
                x,
                y,
                text_c.as_ptr(),
                &mut strex,
            )
        } else {
            gdImageStringFT(
                im,
                brect.as_mut_ptr(),
                col,
                font_c.as_ptr(),
                size,
                angle,
                x,
                y,
                text_c.as_ptr(),
            )
        }
    };
    if !error.is_null() {
        let msg = unsafe { std::ffi::CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        vm.warn(msg);
        return Zval::Bool(false);
    }
    let mut arr = ZArray::new();
    for v in brect {
        arr.push(Zval::Long(v as i64));
    }
    Zval::arr(arr)
}

fn imagettftext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_fttext(vm, args, false)
}

fn imagettfbbox(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_fttext(vm, args, true)
}

fn imagefttext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_fttext(vm, args, false)
}

fn imageftbbox(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    helper_fttext(vm, args, true)
}

fn gd_info(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    arr.set("GD Version".into(), Zval::from("2.3.3"));
    arr.set("FreeType Support".into(), Zval::Bool(true));
    arr.set("FreeType Linkage".into(), Zval::from("with freetype"));
    arr.set("GIF Read Support".into(), Zval::Bool(true));
    arr.set("GIF Create Support".into(), Zval::Bool(true));
    arr.set("JPEG Support".into(), Zval::Bool(true));
    arr.set("PNG Support".into(), Zval::Bool(true));
    arr.set("WBMP Support".into(), Zval::Bool(true));
    arr.set("XPM Support".into(), Zval::Bool(false));
    arr.set("XBM Support".into(), Zval::Bool(true));
    arr.set("WebP Support".into(), Zval::Bool(true));
    arr.set("BMP Support".into(), Zval::Bool(true));
    arr.set("AVIF Support".into(), Zval::Bool(true));
    arr.set("TGA Read Support".into(), Zval::Bool(true));
    arr.set("JIS-mapped Japanese Font Support".into(), Zval::Bool(false));
    Zval::arr(arr)
}

/// `PHP_MINIT_FUNCTION(gd)`: route libgd diagnostics through the VM.
pub fn register(_vm: &mut Vm) {
    unsafe { gdSetErrorMethod(Some(gd_error_method)) };
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "imagecreate",
        module: "gd",
        handler: gd_fn!(imagecreate),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatetruecolor",
        module: "gd",
        handler: gd_fn!(imagecreatetruecolor),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesx",
        module: "gd",
        handler: gd_fn!(imagesx),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesy",
        module: "gd",
        handler: gd_fn!(imagesy),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageistruecolor",
        module: "gd",
        handler: gd_fn!(imageistruecolor),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagetypes",
        module: "gd",
        handler: gd_fn!(imagetypes),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorallocate",
        module: "gd",
        handler: gd_fn!(imagecolorallocate),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorallocatealpha",
        module: "gd",
        handler: gd_fn!(imagecolorallocatealpha),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"alpha"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolordeallocate",
        module: "gd",
        handler: gd_fn!(imagecolordeallocate),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorresolve",
        module: "gd",
        handler: gd_fn!(imagecolorresolve),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorresolvealpha",
        module: "gd",
        handler: gd_fn!(imagecolorresolvealpha),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"alpha"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorclosest",
        module: "gd",
        handler: gd_fn!(imagecolorclosest),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorclosestalpha",
        module: "gd",
        handler: gd_fn!(imagecolorclosestalpha),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"alpha"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorclosesthwb",
        module: "gd",
        handler: gd_fn!(imagecolorclosesthwb),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorexact",
        module: "gd",
        handler: gd_fn!(imagecolorexact),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorexactalpha",
        module: "gd",
        handler: gd_fn!(imagecolorexactalpha),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"alpha"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorat",
        module: "gd",
        handler: gd_fn!(imagecolorat),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorsforindex",
        module: "gd",
        handler: gd_fn!(imagecolorsforindex),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorset",
        module: "gd",
        handler: gd_fn!(imagecolorset),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"red"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"green"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"blue"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"alpha"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(3)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolorstotal",
        module: "gd",
        handler: gd_fn!(imagecolorstotal),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolortransparent",
        module: "gd",
        handler: gd_fn!(imagecolortransparent),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageinterlace",
        module: "gd",
        handler: gd_fn!(imageinterlace),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"enable"),
                    ty: Some(crate::types::TypeDecl::simple(7)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagealphablending",
        module: "gd",
        handler: gd_fn!(imagealphablending),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"enable"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesavealpha",
        module: "gd",
        handler: gd_fn!(imagesavealpha),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"enable"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageantialias",
        module: "gd",
        handler: gd_fn!(imageantialias),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"enable"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageresolution",
        module: "gd",
        handler: gd_fn!(imageresolution),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"resolution_x"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"resolution_y"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(68)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagepalettecopy",
        module: "gd",
        handler: gd_fn!(imagepalettecopy),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(512)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagetruecolortopalette",
        module: "gd",
        handler: gd_fn!(imagetruecolortopalette),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dither"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"num_colors"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagepalettetotruecolor",
        module: "gd",
        handler: gd_fn!(imagepalettetotruecolor),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegammacorrect",
        module: "gd",
        handler: gd_fn!(imagegammacorrect),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"input_gamma"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"output_gamma"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagedestroy",
        module: "gd",
        handler: gd_fn!(imagedestroy),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 6144,
            required: Some(1),
            attrs: vec![crate::func::AttrDecl {
                name: crate::zval::ZStr::from_slice(b"Deprecated"),
                args: vec![
                    (
                        Some(crate::zval::ZStr::from_slice(b"since")),
                        crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                            crate::zval::ZStr::from_slice(b"8.5"),
                        )),
                    ),
                    (
                        Some(crate::zval::ZStr::from_slice(b"message")),
                        crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                            crate::zval::ZStr::from_slice(b"as it has no effect since PHP 8.0"),
                        )),
                    ),
                ],
                line: 1,
                strict_types: false,
                validation_error: None,
            }],
            doc: None,
            line_start: 2,
            line_end: 2,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetpixel",
        module: "gd",
        handler: gd_fn!(imagesetpixel),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageline",
        module: "gd",
        handler: gd_fn!(imageline),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagedashedline",
        module: "gd",
        handler: gd_fn!(imagedashedline),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagerectangle",
        module: "gd",
        handler: gd_fn!(imagerectangle),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilledrectangle",
        module: "gd",
        handler: gd_fn!(imagefilledrectangle),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagearc",
        module: "gd",
        handler: gd_fn!(imagearc),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"start_angle"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"end_angle"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(8),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilledarc",
        module: "gd",
        handler: gd_fn!(imagefilledarc),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"start_angle"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"end_angle"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"style"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(9),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageellipse",
        module: "gd",
        handler: gd_fn!(imageellipse),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilledellipse",
        module: "gd",
        handler: gd_fn!(imagefilledellipse),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"center_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilltoborder",
        module: "gd",
        handler: gd_fn!(imagefilltoborder),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"border_color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefill",
        module: "gd",
        handler: gd_fn!(imagefill),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagepolygon",
        module: "gd",
        handler: gd_fn!(imagepolygon),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"points"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"num_points_or_color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageopenpolygon",
        module: "gd",
        handler: gd_fn!(imageopenpolygon),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"points"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"num_points_or_color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilledpolygon",
        module: "gd",
        handler: gd_fn!(imagefilledpolygon),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"points"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"num_points_or_color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetstyle",
        module: "gd",
        handler: gd_fn!(imagesetstyle),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"style"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetthickness",
        module: "gd",
        handler: gd_fn!(imagesetthickness),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"thickness"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetbrush",
        module: "gd",
        handler: gd_fn!(imagesetbrush),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"brush"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesettile",
        module: "gd",
        handler: gd_fn!(imagesettile),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"tile"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetclip",
        module: "gd",
        handler: gd_fn!(imagesetclip),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y1"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y2"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegetclip",
        module: "gd",
        handler: gd_fn!(imagegetclip),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecolormatch",
        module: "gd",
        handler: gd_fn!(imagecolormatch),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image1"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image2"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagelayereffect",
        module: "gd",
        handler: gd_fn!(imagelayereffect),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"effect"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromstring",
        module: "gd",
        handler: gd_fn!(imagecreatefromstring),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"data"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefrompng",
        module: "gd",
        handler: gd_fn!(imagecreatefrompng),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromjpeg",
        module: "gd",
        handler: gd_fn!(imagecreatefromjpeg),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromgif",
        module: "gd",
        handler: gd_fn!(imagecreatefromgif),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromwebp",
        module: "gd",
        handler: gd_fn!(imagecreatefromwebp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromavif",
        module: "gd",
        handler: gd_fn!(imagecreatefromavif),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefrombmp",
        module: "gd",
        handler: gd_fn!(imagecreatefrombmp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromtga",
        module: "gd",
        handler: gd_fn!(imagecreatefromtga),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromwbmp",
        module: "gd",
        handler: gd_fn!(imagecreatefromwbmp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromxbm",
        module: "gd",
        handler: gd_fn!(imagecreatefromxbm),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromgd",
        module: "gd",
        handler: gd_fn!(imagecreatefromgd),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromgd2",
        module: "gd",
        handler: gd_fn!(imagecreatefromgd2),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecreatefromgd2part",
        module: "gd",
        handler: gd_fn!(imagecreatefromgd2part),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(5),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagepng",
        module: "gd",
        handler: gd_fn!(imagepng),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"quality"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"filters"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagejpeg",
        module: "gd",
        handler: gd_fn!(imagejpeg),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"quality"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegif",
        module: "gd",
        handler: gd_fn!(imagegif),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagewebp",
        module: "gd",
        handler: gd_fn!(imagewebp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"quality"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageavif",
        module: "gd",
        handler: gd_fn!(imageavif),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"quality"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"speed"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagebmp",
        module: "gd",
        handler: gd_fn!(imagebmp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"compressed"),
                    ty: Some(crate::types::TypeDecl::simple(6)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Bool(true))),
                    default_text: Some("true".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagewbmp",
        module: "gd",
        handler: gd_fn!(imagewbmp),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"foreground_color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagexbm",
        module: "gd",
        handler: gd_fn!(imagexbm),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"filename"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"foreground_color"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegd",
        module: "gd",
        handler: gd_fn!(imagegd),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegd2",
        module: "gd",
        handler: gd_fn!(imagegd2),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"file"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"chunk_size"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(128))),
                    default_text: Some("128".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mode"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"IMG_GD2_RAW"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("IMG_GD2_RAW".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecopy",
        module: "gd",
        handler: gd_fn!(imagecopy),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(8),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecopymerge",
        module: "gd",
        handler: gd_fn!(imagecopymerge),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"pct"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(9),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecopymergegray",
        module: "gd",
        handler: gd_fn!(imagecopymergegray),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"pct"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(9),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecopyresized",
        module: "gd",
        handler: gd_fn!(imagecopyresized),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(10),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecopyresampled",
        module: "gd",
        handler: gd_fn!(imagecopyresampled),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dst_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"src_height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(10),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagerotate",
        module: "gd",
        handler: gd_fn!(imagerotate),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"angle"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"background_color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecrop",
        module: "gd",
        handler: gd_fn!(imagecrop),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"rectangle"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecropauto",
        module: "gd",
        handler: gd_fn!(imagecropauto),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mode"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"IMG_CROP_DEFAULT"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("IMG_CROP_DEFAULT".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"threshold"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Double(
                        f64::from_bits(4602678819172646912),
                    ))),
                    default_text: Some("0.5".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagescale",
        module: "gd",
        handler: gd_fn!(imagescale),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"width"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"height"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))),
                    default_text: Some("-1".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mode"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"IMG_BILINEAR_FIXED"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("IMG_BILINEAR_FIXED".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageflip",
        module: "gd",
        handler: gd_fn!(imageflip),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mode"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefilter",
        module: "gd",
        handler: gd_fn!(imagefilter),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"filter"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"args"),
                    ty: None,
                    by_ref: false,
                    variadic: true,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4352,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageconvolution",
        module: "gd",
        handler: gd_fn!(imageconvolution),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"matrix"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"divisor"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"offset"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageaffine",
        module: "gd",
        handler: gd_fn!(imageaffine),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"affine"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"clip"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdImage"),
                )],
            }),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageaffinematrixget",
        module: "gd",
        handler: gd_fn!(imageaffinematrixget),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"type"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageaffinematrixconcat",
        module: "gd",
        handler: gd_fn!(imageaffinematrixconcat),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"matrix1"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"matrix2"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagegetinterpolation",
        module: "gd",
        handler: gd_fn!(imagegetinterpolation),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"image"),
                ty: Some(crate::types::TypeDecl {
                    mask: 0,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdImage"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagesetinterpolation",
        module: "gd",
        handler: gd_fn!(imagesetinterpolation),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"method"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"IMG_BILINEAR_FIXED"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("IMG_BILINEAR_FIXED".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefontwidth",
        module: "gd",
        handler: gd_fn!(imagefontwidth),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"font"),
                ty: Some(crate::types::TypeDecl {
                    mask: 8,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdFont"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefontheight",
        module: "gd",
        handler: gd_fn!(imagefontheight),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"font"),
                ty: Some(crate::types::TypeDecl {
                    mask: 8,
                    classes: vec![crate::types::TypeClass::Name(
                        crate::zval::ZStr::from_slice(b"GdFont"),
                    )],
                }),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagechar",
        module: "gd",
        handler: gd_fn!(imagechar),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 8,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdFont"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"char"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagecharup",
        module: "gd",
        handler: gd_fn!(imagecharup),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 8,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdFont"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"char"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagestring",
        module: "gd",
        handler: gd_fn!(imagestring),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 8,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdFont"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagestringup",
        module: "gd",
        handler: gd_fn!(imagestringup),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 8,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdFont"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(4)),
            flags: 4096,
            required: Some(6),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageloadfont",
        module: "gd",
        handler: gd_fn!(imageloadfont),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"filename"),
                ty: Some(crate::types::TypeDecl::simple(32)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"GdFont"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagettftext",
        module: "gd",
        handler: gd_fn!(imagettftext),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"size"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"angle"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font_filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"text"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(8),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagettfbbox",
        module: "gd",
        handler: gd_fn!(imagettfbbox),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"size"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"angle"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font_filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imagefttext",
        module: "gd",
        handler: gd_fn!(imagefttext),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"image"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"GdImage"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"size"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"angle"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"x"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"y"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"color"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font_filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"text"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(8),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "imageftbbox",
        module: "gd",
        handler: gd_fn!(imageftbbox),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"size"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"angle"),
                    ty: Some(crate::types::TypeDecl::simple(16)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"font_filename"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"string"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"options"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(
                        crate::builtins::signatures::empty_array_default(),
                    )),
                    default_text: Some("[]".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(66)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gd_info",
        module: "gd",
        handler: gd_fn!(gd_info),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![],
            return_type: Some(crate::types::TypeDecl::simple(64)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
];

// Owns native handles/scalars only; no collectable PHP references.
impl crate::object::NativeData for GdImageData {
    fn trace(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(brush) = &self.brush {
            f(brush);
        }
        if let Some(tile) = &self.tile {
            f(tile);
        }
    }
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(GdFontData, GdFontData { ptr: _, custom: _ });
