//! PHP's `gd` extension over system libgd (`libgd.3.dylib`).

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
}

const GD_ANTI_ALIASED: c_int = -7;

pub struct GdImageData {
    pub ptr: *mut gdImage,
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

pub fn wrap_image(vm: &mut Vm, im: *mut gdImage) -> Zval {
    if im.is_null() {
        return Zval::Bool(false);
    }
    let Some(ce) = vm.find_class(b"GdImage") else {
        unsafe { gdImageDestroy(im) };
        return Zval::Bool(false);
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = Extra::Native(Box::new(GdImageData { ptr: im }));
    Zval::Obj(obj)
}

pub fn get_image(vm: &mut Vm, val: &Zval, arg_idx: usize) -> Option<*mut gdImage> {
    match val.deref() {
        Zval::Obj(obj) => {
            let extra = obj.extra.borrow();
            if let Extra::Native(b) = &*extra {
                if let Some(d) = b.downcast_ref::<GdImageData>() {
                    return Some(d.ptr);
                }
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

fn imagecreate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecreatetruecolor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagesx(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let sx = unsafe { (*im).sx };
    Zval::Long(sx as i64)
}

fn imagesy(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let sy = unsafe { (*im).sy };
    Zval::Long(sy as i64)
}

fn imageistruecolor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let tc = unsafe { (*im).true_color != 0 };
    Zval::Bool(tc)
}

fn imagetypes(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Long(495)
}

fn imagecolorallocate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorallocatealpha(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolordeallocate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorresolve(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorresolvealpha(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorclosest(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorclosestalpha(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorclosesthwb(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorexact(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorexactalpha(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorat(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorsforindex(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorset(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolorstotal(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let total = unsafe { (*im).colors_total };
    Zval::Long(total as i64)
}

fn imagecolortransparent(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imageinterlace(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagealphablending(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagesavealpha(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imageantialias(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imageresolution(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagepalettecopy(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(dst) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(src) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    unsafe { gdImagePaletteCopy(dst, src) };
    Zval::Null
}

fn imagetruecolortopalette(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let dither = if crate::vm::ops::truthy(&arg(args, 1)) {
        1
    } else {
        0
    };
    let ncolors = crate::vm::ops::to_long(&arg(args, 2));
    if ncolors <= 0 || ncolors >= i32::MAX as i64 {
        vm.arg_value_error(
            3,
            &format!("must be greater than 0 and less than {}", i32::MAX),
        );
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

fn imagepalettetotruecolor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let res = unsafe { gdImagePaletteToTrueColor(im) };
    Zval::Bool(res != 0)
}

fn imagegammacorrect(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagedestroy(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Bool(true)
}

fn imagesetpixel(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    unsafe { gdImageSetPixel(im, x, y, col) };
    Zval::Bool(true)
}

fn imageline(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagedashedline(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagerectangle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagefilledrectangle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagearc(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagefilledarc(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imageellipse(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagefilledellipse(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagefilltoborder(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagefill(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let x = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let y = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let col = crate::vm::ops::to_long(&arg(args, 3)) as c_int;
    unsafe { gdImageFill(im, x, y, col) };
    Zval::Bool(true)
}

fn helper_imagepolygon(vm: &mut Vm, args: &mut [Zval], fn_name: &str, filled: i32) -> Zval {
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
        vm.arg_value_error(3, "must be greater than or equal to 3");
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
            Some(z) => crate::vm::ops::to_long(z) as c_int,
            None => 0,
        };
        let y = match arr.get_int(i * 2 + 1) {
            Some(z) => crate::vm::ops::to_long(z) as c_int,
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

fn imagepolygon(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    helper_imagepolygon(vm, args, "imagepolygon", 0)
}

fn imageopenpolygon(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    helper_imagepolygon(vm, args, "imageopenpolygon", -1)
}

fn imagefilledpolygon(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    helper_imagepolygon(vm, args, "imagefilledpolygon", 1)
}

fn imagesetstyle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        styles.push(crate::vm::ops::to_long(val) as c_int);
    }
    unsafe {
        gdImageSetStyle(im, styles.as_mut_ptr(), styles.len() as c_int);
    }
    Zval::Bool(true)
}

fn imagesetthickness(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let thick = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    unsafe { gdImageSetThickness(im, thick) };
    Zval::Bool(true)
}

fn imagesetbrush(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(brush) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    unsafe { gdImageSetBrush(im, brush) };
    Zval::Bool(true)
}

fn imagesettile(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let Some(tile) = get_image(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    unsafe { gdImageSetTile(im, tile) };
    Zval::Bool(true)
}

fn imagesetclip(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagegetclip(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagecolormatch(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagelayereffect(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let effect = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    unsafe { gdImageAlphaBlending(im, effect) };
    Zval::Bool(true)
}

fn write_image_bytes(vm: &mut Vm, file_arg: Option<&Zval>, bytes: &[u8], fn_name: &str) -> Zval {
    match file_arg {
        None | Some(Zval::Null) => {
            vm.output_write(bytes);
            Zval::Bool(true)
        }
        Some(Zval::Str(s)) => {
            if s.contains(&0) {
                vm.arg_type_error(2, "must not contain null bytes");
                return Zval::Null;
            }
            let path = crate::builtins::fs::os_path(s.as_bytes());
            match std::fs::write(path, bytes) {
                Ok(_) => Zval::Bool(true),
                Err(_) => {
                    let path_lossy = String::from_utf8_lossy(s.as_bytes());
                    vm.warn(format!("{fn_name}(): Unable to open \"{path_lossy}\" for writing"));
                    Zval::Bool(false)
                }
            }
        }
        Some(z @ Zval::Resource(_)) => {
            if let Some(mut stream) = crate::resource::stream_of(vm, z) {
                match crate::builtins::streams::write_stream(vm, &mut stream, bytes, fn_name) {
                    Some(n) if n == bytes.len() => Zval::Bool(true),
                    _ => Zval::Bool(false),
                }
            } else {
                let type_name = z.gettype();
                vm.arg_type_error(
                    2,
                    &format!("must be a file name or a stream resource, {type_name} given"),
                );
                Zval::Null
            }
        }
        Some(other) => {
            let type_name = other.gettype();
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
    let in_ctx = unsafe {
        gdNewDynamicCtxEx(bytes.len() as c_int, bytes.as_ptr() as *mut c_void, 0)
    };
    if in_ctx.is_null() {
        return Zval::Bool(false);
    }
    let im = reader(in_ctx);
    unsafe {
        if let Some(free_fn) = (*in_ctx).gd_free {
            free_fn(in_ctx);
        }
    }
    if im.is_null() {
        if let Some(src) = source_desc {
            vm.warn(format!("{fn_name}(): \"{src}\" is not a valid {format_name} file"));
        } else {
            vm.warn(format!("{fn_name}(): Passed data is not in \"{format_name}\" format"));
        }
        return Zval::Bool(false);
    }
    wrap_image(vm, im)
}

fn read_image_file<F>(
    vm: &mut Vm,
    args: &[Zval],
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
    let path = crate::builtins::fs::os_path(s.as_bytes());
    let filename_lossy = String::from_utf8_lossy(s.as_bytes());
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => {
            vm.warn(format!(
                "{fn_name}({filename_lossy}): Failed to open stream: No such file or directory"
            ));
            return Zval::Bool(false);
        }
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

fn imagepng(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        if q < -1 || q > 9 {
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

fn imagejpeg(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        if q < -1 || q > 100 {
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

fn imagegif(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagewebp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imageavif(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        if q < -1 || q > 100 {
            vm.arg_value_error(3, "must be between -1 and 100");
            return Zval::Null;
        }
        q as c_int
    } else {
        -1
    };
    let speed = if has_arg(args, 3) && !arg(args, 3).is_null() {
        let s = crate::vm::ops::to_long(&arg(args, 3));
        if s < -1 || s > 10 {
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

fn imagebmp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(im) = get_image(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let file_arg = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    let compressed = if has_arg(args, 2) && !arg(args, 2).is_null() {
        if crate::vm::ops::truthy(&arg(args, 2)) { 1 } else { 0 }
    } else {
        1
    };
    output_image_with_ctx(vm, im, file_arg.as_ref(), "imagebmp", |im, ctx| unsafe {
        gdImageBmpCtx(im, ctx, compressed);
    })
}

fn imagewbmp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn imagexbm(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    let res = match &file_arg {
        None => {
            vm.output_write(slice);
            Zval::Bool(true)
        }
        Some(s) => {
            let path = crate::builtins::fs::os_path(s.as_bytes());
            match std::fs::write(path, slice) {
                Ok(_) => Zval::Bool(true),
                Err(_) => {
                    let path_lossy = String::from_utf8_lossy(s.as_bytes());
                    vm.warn(format!("imagexbm(): Unable to open \"{path_lossy}\" for writing"));
                    Zval::Bool(false)
                }
            }
        }
    };
    unsafe {
        libc::free(data);
    }
    res
}

fn imagegd(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        let Ok(c_path) = CString::new(s.as_bytes()) else {
            return Zval::Bool(false);
        };
        let fp = unsafe { libc::fopen(c_path.as_ptr(), b"wb\0".as_ptr() as *const c_char) };
        if fp.is_null() {
            vm.warn(format!("imagegd(): Unable to open \"{path_lossy}\" for writing"));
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

fn imagegd2(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        if cs == -1 {
            128
        } else {
            cs as c_int
        }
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
        let Ok(c_path) = CString::new(s.as_bytes()) else {
            return Zval::Bool(false);
        };
        let fp = unsafe { libc::fopen(c_path.as_ptr(), b"wb\0".as_ptr() as *const c_char) };
        if fp.is_null() {
            vm.warn(format!("imagegd2(): Unable to open \"{path_lossy}\" for writing"));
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

fn imagecreatefromstring(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let data_arg = arg(args, 0);
    let Zval::Str(ref s) = data_arg else {
        vm.arg_type_error(1, "string");
        return Zval::Null;
    };
    let data = s.as_bytes();
    if data.len() < 12 {
        vm.warn("imagecreatefromstring(): Data is not in a recognized format");
        return Zval::Bool(false);
    }
    let res = if data.starts_with(b"gd2") {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "GD2", |ctx| unsafe {
            gdImageCreateFromGd2Ctx(ctx)
        })
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "JPEG", |ctx| unsafe {
            gdImageCreateFromJpegCtx(ctx)
        })
    } else if data.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "PNG", |ctx| unsafe {
            gdImageCreateFromPngCtx(ctx)
        })
    } else if data.starts_with(b"GIF") {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "GIF", |ctx| unsafe {
            gdImageCreateFromGifCtx(ctx)
        })
    } else if data.starts_with(b"BM") {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "BMP", |ctx| unsafe {
            gdImageCreateFromBmpCtx(ctx)
        })
    } else if data.starts_with(b"RIFF") && data.len() >= 12 && &data[8..12] == b"WEBP" {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "WEBP", |ctx| unsafe {
            gdImageCreateFromWebpCtx(ctx)
        })
    } else if is_avif_data(data) {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "AVIF", |ctx| unsafe {
            gdImageCreateFromAvifCtx(ctx)
        })
    } else if data[0] == 0 {
        read_image_from_bytes(vm, data, None, "imagecreatefromstring", "WBMP", |ctx| unsafe {
            gdImageCreateFromWBMPCtx(ctx)
        })
    } else {
        vm.warn("imagecreatefromstring(): Data is not in a recognized format");
        return Zval::Bool(false);
    };

    if matches!(res, Zval::Bool(false)) {
        vm.warn("imagecreatefromstring(): Couldn't create GD Image Stream out of Data");
    }
    res
}

fn imagecreatefrompng(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefrompng", "PNG", |ctx| unsafe {
        gdImageCreateFromPngCtx(ctx)
    })
}

fn imagecreatefromjpeg(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromjpeg", "JPEG", |ctx| unsafe {
        gdImageCreateFromJpegCtx(ctx)
    })
}

fn imagecreatefromgif(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromgif", "GIF", |ctx| unsafe {
        gdImageCreateFromGifCtx(ctx)
    })
}

fn imagecreatefromwebp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromwebp", "WEBP", |ctx| unsafe {
        gdImageCreateFromWebpCtx(ctx)
    })
}

fn imagecreatefromavif(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromavif", "AVIF", |ctx| unsafe {
        gdImageCreateFromAvifCtx(ctx)
    })
}

fn imagecreatefrombmp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefrombmp", "BMP", |ctx| unsafe {
        gdImageCreateFromBmpCtx(ctx)
    })
}

fn imagecreatefromtga(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromtga", "TGA", |ctx| unsafe {
        gdImageCreateFromTgaCtx(ctx)
    })
}

fn imagecreatefromwbmp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromwbmp", "WBMP", |ctx| unsafe {
        gdImageCreateFromWBMPCtx(ctx)
    })
}

fn imagecreatefromxbm(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    let Ok(c_path) = CString::new(s.as_bytes()) else {
        return Zval::Bool(false);
    };
    let fp = unsafe { libc::fopen(c_path.as_ptr(), b"rb\0".as_ptr() as *const c_char) };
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
    if im.is_null() {
        vm.warn(format!(
            "imagecreatefromxbm(): \"{filename_lossy}\" is not a valid XBM file"
        ));
        return Zval::Bool(false);
    }
    wrap_image(vm, im)
}

fn imagecreatefromgd(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromgd", "GD", |ctx| unsafe {
        gdImageCreateFromGdCtx(ctx)
    })
}

fn imagecreatefromgd2(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    read_image_file(vm, args, "imagecreatefromgd2", "GD2", |ctx| unsafe {
        gdImageCreateFromGd2Ctx(ctx)
    })
}

fn imagecreatefromgd2part(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn gd_info(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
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

pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("imagecreate", imagecreate),
    ("imagecreatetruecolor", imagecreatetruecolor),
    ("imagesx", imagesx),
    ("imagesy", imagesy),
    ("imageistruecolor", imageistruecolor),
    ("imagetypes", imagetypes),
    ("imagecolorallocate", imagecolorallocate),
    ("imagecolorallocatealpha", imagecolorallocatealpha),
    ("imagecolordeallocate", imagecolordeallocate),
    ("imagecolorresolve", imagecolorresolve),
    ("imagecolorresolvealpha", imagecolorresolvealpha),
    ("imagecolorclosest", imagecolorclosest),
    ("imagecolorclosestalpha", imagecolorclosestalpha),
    ("imagecolorclosesthwb", imagecolorclosesthwb),
    ("imagecolorexact", imagecolorexact),
    ("imagecolorexactalpha", imagecolorexactalpha),
    ("imagecolorat", imagecolorat),
    ("imagecolorsforindex", imagecolorsforindex),
    ("imagecolorset", imagecolorset),
    ("imagecolorstotal", imagecolorstotal),
    ("imagecolortransparent", imagecolortransparent),
    ("imageinterlace", imageinterlace),
    ("imagealphablending", imagealphablending),
    ("imagesavealpha", imagesavealpha),
    ("imageantialias", imageantialias),
    ("imageresolution", imageresolution),
    ("imagepalettecopy", imagepalettecopy),
    ("imagetruecolortopalette", imagetruecolortopalette),
    ("imagepalettetotruecolor", imagepalettetotruecolor),
    ("imagegammacorrect", imagegammacorrect),
    ("imagedestroy", imagedestroy),
    ("imagesetpixel", imagesetpixel),
    ("imageline", imageline),
    ("imagedashedline", imagedashedline),
    ("imagerectangle", imagerectangle),
    ("imagefilledrectangle", imagefilledrectangle),
    ("imagearc", imagearc),
    ("imagefilledarc", imagefilledarc),
    ("imageellipse", imageellipse),
    ("imagefilledellipse", imagefilledellipse),
    ("imagefilltoborder", imagefilltoborder),
    ("imagefill", imagefill),
    ("imagepolygon", imagepolygon),
    ("imageopenpolygon", imageopenpolygon),
    ("imagefilledpolygon", imagefilledpolygon),
    ("imagesetstyle", imagesetstyle),
    ("imagesetthickness", imagesetthickness),
    ("imagesetbrush", imagesetbrush),
    ("imagesettile", imagesettile),
    ("imagesetclip", imagesetclip),
    ("imagegetclip", imagegetclip),
    ("imagecolormatch", imagecolormatch),
    ("imagelayereffect", imagelayereffect),
    ("imagecreatefromstring", imagecreatefromstring),
    ("imagecreatefrompng", imagecreatefrompng),
    ("imagecreatefromjpeg", imagecreatefromjpeg),
    ("imagecreatefromgif", imagecreatefromgif),
    ("imagecreatefromwebp", imagecreatefromwebp),
    ("imagecreatefromavif", imagecreatefromavif),
    ("imagecreatefrombmp", imagecreatefrombmp),
    ("imagecreatefromtga", imagecreatefromtga),
    ("imagecreatefromwbmp", imagecreatefromwbmp),
    ("imagecreatefromxbm", imagecreatefromxbm),
    ("imagecreatefromgd", imagecreatefromgd),
    ("imagecreatefromgd2", imagecreatefromgd2),
    ("imagecreatefromgd2part", imagecreatefromgd2part),
    ("imagepng", imagepng),
    ("imagejpeg", imagejpeg),
    ("imagegif", imagegif),
    ("imagewebp", imagewebp),
    ("imageavif", imageavif),
    ("imagebmp", imagebmp),
    ("imagewbmp", imagewbmp),
    ("imagexbm", imagexbm),
    ("imagegd", imagegd),
    ("imagegd2", imagegd2),
    ("gd_info", gd_info),
];
