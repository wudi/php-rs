//! Native payloads for Imagick objects.

use std::rc::Rc;

use crate::class::ClassEntry;
use crate::object::{Extra, NativeData};
use crate::vm::Vm;

use super::ffi::{self, DrawingWand, KernelInfo, MagickWand, PixelIterator, PixelWand};

pub(super) struct ImagickData {
    pub wand: *mut MagickWand,
    pub next_out_of_bound: bool,
    pub progress: Option<crate::zval::Zval>,
    pub progress_file: Option<Vec<u8>>,
}

pub(super) struct DrawData {
    pub wand: *mut DrawingWand,
}

pub(super) struct PixelData {
    pub wand: *mut PixelWand,
    pub from_iterator: bool,
}

pub(super) struct IteratorData {
    pub wand: *mut PixelIterator,
    pub initialized: bool,
}

pub(super) struct KernelData {
    pub kernel: *mut KernelInfo,
}

impl NativeData for ImagickData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(cb) = &self.progress {
            visit(cb);
        }
    }
}
impl NativeData for DrawData {
    fn trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}
}
impl NativeData for PixelData {
    fn trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}
}
impl NativeData for IteratorData {
    fn trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}
}
impl NativeData for KernelData {
    fn trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}
}

impl Drop for ImagickData {
    fn drop(&mut self) {
        if !self.wand.is_null() {
            unsafe {
                ffi::DestroyMagickWand(self.wand);
            }
            self.wand = std::ptr::null_mut();
        }
    }
}
impl Drop for DrawData {
    fn drop(&mut self) {
        if !self.wand.is_null() {
            unsafe {
                ffi::DestroyDrawingWand(self.wand);
            }
            self.wand = std::ptr::null_mut();
        }
    }
}
impl Drop for PixelData {
    fn drop(&mut self) {
        if !self.wand.is_null() && !self.from_iterator {
            unsafe {
                ffi::DestroyPixelWand(self.wand);
            }
            self.wand = std::ptr::null_mut();
        }
    }
}
impl Drop for IteratorData {
    fn drop(&mut self) {
        if !self.wand.is_null() {
            unsafe {
                ffi::DestroyPixelIterator(self.wand);
            }
            self.wand = std::ptr::null_mut();
        }
    }
}
impl Drop for KernelData {
    fn drop(&mut self) {
        if !self.kernel.is_null() {
            unsafe {
                ffi::phprs_destroy_kernel(self.kernel);
            }
            self.kernel = std::ptr::null_mut();
        }
    }
}

fn extra<T: NativeData + 'static>(data: T) -> Extra {
    Extra::Native(Box::new(data))
}

pub(super) fn create_imagick(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    ffi::ensure_init();
    extra(ImagickData {
        wand: unsafe { ffi::NewMagickWand() },
        next_out_of_bound: false,
        progress: None,
        progress_file: None,
    })
}
pub(super) fn create_draw(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    ffi::ensure_init();
    extra(DrawData {
        wand: unsafe { ffi::NewDrawingWand() },
    })
}
pub(super) fn create_pixel(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    ffi::ensure_init();
    extra(PixelData {
        wand: std::ptr::null_mut(),
        from_iterator: false,
    })
}
pub(super) fn create_pixel_iterator(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    extra(IteratorData {
        wand: std::ptr::null_mut(),
        initialized: false,
    })
}
pub(super) fn create_kernel(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    extra(KernelData {
        kernel: std::ptr::null_mut(),
    })
}

pub(super) fn clone_imagick(_vm: &mut Vm, obj: &crate::object::ZObj) -> Option<Extra> {
    obj.native::<ImagickData, _>(|d| {
        extra(ImagickData {
            wand: unsafe { ffi::CloneMagickWand(d.wand) },
            next_out_of_bound: d.next_out_of_bound,
            progress: d.progress.clone(),
            progress_file: d.progress_file.clone(),
        })
    })
}
pub(super) fn clone_draw(_vm: &mut Vm, obj: &crate::object::ZObj) -> Option<Extra> {
    obj.native::<DrawData, _>(|d| {
        extra(DrawData {
            wand: unsafe { ffi::CloneDrawingWand(d.wand) },
        })
    })
}
pub(super) fn clone_pixel(_vm: &mut Vm, obj: &crate::object::ZObj) -> Option<Extra> {
    obj.native::<PixelData, _>(|d| {
        extra(PixelData {
            wand: if d.wand.is_null() {
                std::ptr::null_mut()
            } else {
                unsafe { ffi::ClonePixelWand(d.wand) }
            },
            from_iterator: false,
        })
    })
}
pub(super) fn clone_kernel(_vm: &mut Vm, obj: &crate::object::ZObj) -> Option<Extra> {
    obj.native::<KernelData, _>(|d| {
        extra(KernelData {
            kernel: unsafe { ffi::phprs_clone_kernel(d.kernel) },
        })
    })
}

pub(super) fn imagick_wand(vm: &mut Vm, empty_check: bool) -> Option<*mut MagickWand> {
    let this = vm.this()?;
    super::progress::bind_progress_vm(vm);
    let wand = this.native::<ImagickData, _>(|d| d.wand)?;
    if wand.is_null() {
        super::methods::throw_imagick(vm, "Imagick is not initialized", 1);
        return None;
    }
    if empty_check && unsafe { ffi::MagickGetNumberImages(wand) } == 0 {
        super::methods::throw_imagick(vm, "Can not process empty Imagick object", 1);
        return None;
    }
    Some(wand)
}

pub(super) fn draw_wand(vm: &mut Vm, _empty: bool) -> Option<*mut DrawingWand> {
    let this = vm.this()?;
    let wand = this.native::<DrawData, _>(|d| d.wand)?;
    if wand.is_null() {
        super::methods::throw_class(
            vm,
            "ImagickDrawException",
            "ImagickDraw is not initialized",
            2,
        );
        return None;
    }
    Some(wand)
}

pub(super) fn pixel_wand(vm: &mut Vm, empty: bool) -> Option<*mut PixelWand> {
    let this = vm.this()?;
    let wand = this.native::<PixelData, _>(|d| d.wand);
    match wand {
        Some(wand) if !empty || !wand.is_null() => Some(wand),
        _ => {
            super::methods::throw_class(
                vm,
                "ImagickPixelException",
                "Can not process empty ImagickPixel object",
                4,
            );
            None
        }
    }
}

pub(super) fn iterator_wand(vm: &mut Vm, _empty: bool) -> Option<*mut PixelIterator> {
    let this = vm.this()?;
    let wand = this.native::<IteratorData, _>(|d| d.wand)?;
    if wand.is_null() {
        super::methods::throw_class(
            vm,
            "ImagickPixelIteratorException",
            "ImagickPixelIterator is not initialized",
            3,
        );
        return None;
    }
    Some(wand)
}

pub(super) fn kernel_ptr(vm: &mut Vm, empty: bool) -> Option<*mut KernelInfo> {
    let this = vm.this()?;
    let kernel = this.native::<KernelData, _>(|d| d.kernel)?;
    if empty && kernel.is_null() {
        super::methods::throw_class(
            vm,
            "ImagickKernelException",
            "ImagickKernel is empty, cannot be used",
            5,
        );
        return None;
    }
    Some(kernel)
}

pub(super) fn new_imagick(vm: &mut Vm, wand: *mut MagickWand) -> crate::zval::Zval {
    ffi::ensure_init();
    let Some(ce) = vm.find_class(b"Imagick") else {
        return crate::zval::Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = extra(ImagickData {
        wand,
        next_out_of_bound: false,
        progress: None,
        progress_file: None,
    });
    crate::zval::Zval::Obj(obj)
}

pub(super) fn new_pixel(
    vm: &mut Vm,
    wand: *mut PixelWand,
    from_iterator: bool,
) -> crate::zval::Zval {
    let Some(ce) = vm.find_class(b"ImagickPixel") else {
        return crate::zval::Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = extra(PixelData {
        wand,
        from_iterator,
    });
    crate::zval::Zval::Obj(obj)
}

pub(super) fn new_iterator(vm: &mut Vm, wand: *mut PixelIterator) -> crate::zval::Zval {
    let Some(ce) = vm.find_class(b"ImagickPixelIterator") else {
        return crate::zval::Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = extra(IteratorData {
        wand,
        initialized: true,
    });
    crate::zval::Zval::Obj(obj)
}

pub(super) fn new_kernel(vm: &mut Vm, kernel: *mut KernelInfo) -> crate::zval::Zval {
    let Some(ce) = vm.find_class(b"ImagickKernel") else {
        return crate::zval::Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = extra(KernelData { kernel });
    crate::zval::Zval::Obj(obj)
}

pub(super) fn wand_of_obj(obj: &crate::object::ZObj) -> Option<*mut MagickWand> {
    obj.native::<ImagickData, _>(|d| d.wand)
}
pub(super) fn draw_of_obj(obj: &crate::object::ZObj) -> Option<*mut DrawingWand> {
    obj.native::<DrawData, _>(|d| d.wand)
}
pub(super) fn pixel_of_obj(obj: &crate::object::ZObj) -> Option<*mut PixelWand> {
    obj.native::<PixelData, _>(|d| d.wand)
}
pub(super) fn kernel_of_obj(obj: &crate::object::ZObj) -> Option<*mut KernelInfo> {
    obj.native::<KernelData, _>(|d| d.kernel)
}
