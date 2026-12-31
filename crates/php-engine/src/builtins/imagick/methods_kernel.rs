// ImagickKernel methods. Included from methods.rs.

// ---- ImagickKernel ---------------------------------------------------------

pub(super) fn imagickkernel_frombuiltin(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ffi::ensure_init();
    let kernel = int_arg(args, 0, 0);
    let shape = str_arg(args, 1);
    let Some(c) = c_path(shape.as_bytes()) else {
        return throw_class(vm, "ImagickKernelException", "Failed to create kernel", 5);
    };
    let k = unsafe { ffi::phprs_kernel_from_builtin(kernel, c.as_ptr()) };
    if k.is_null() {
        throw_class(
            vm,
            "ImagickKernelException",
            "Failed to create kernel from builtin",
            5,
        )
    } else {
        wand::new_kernel(vm, k)
    }
}
pub(super) fn imagickkernel_frommatrix(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(matrix) = array_arg(args, 0) else {
        return throw_class(vm, "ImagickKernelException", "Matrix must be an array", 5);
    };
    let mut values = Vec::new();
    let height = matrix.len();
    let mut width = 0usize;
    for row_i in 0..height {
        let Some(row) = matrix.get_int(row_i as i64) else {
            return throw_class(
                vm,
                "ImagickKernelException",
                "Values must be matrix, with the same number of columns in each row.",
                5,
            );
        };
        let row = row.deref();
        let Zval::Arr(r) = row else {
            return throw_class(
                vm,
                "ImagickKernelException",
                "Values must be matrix, with the same number of columns in each row.",
                5,
            );
        };
        let cols = r.len();
        if row_i == 0 {
            width = cols;
        } else if cols != width {
            return throw_class(
                vm,
                "ImagickKernelException",
                "Values must be matrix, with the same number of columns in each row.",
                5,
            );
        }
        for col_i in 0..cols {
            let Some(v) = r.get_int(col_i as i64) else {
                return throw_class(
                    vm,
                    "ImagickKernelException",
                    "Values must be matrix, with the same number of columns in each row.",
                    5,
                );
            };
            let v = v.deref();
            if matches!(v, Zval::Bool(false)) {
                values.push(f64::NAN);
            } else if matches!(v, Zval::Long(_) | Zval::Double(_)) {
                values.push(crate::vm::ops::to_double(&v));
            } else {
                return throw_class(
                    vm,
                    "ImagickKernelException",
                    "Only numbers or false are valid values in a kernel matrix.",
                    5,
                );
            }
        }
    }
    if width == 0 || height == 0 {
        return throw_class(
            vm,
            "ImagickKernelException",
            "Cannot create kernel, matrix is empty.",
            5,
        );
    }
    let (origin_x, origin_y) = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let Some(origin) = array_arg(args, 1) else {
            return throw_class(
                vm,
                "ImagickKernelException",
                "For kernels with even numbered rows or columns, the origin position must be specified.",
                5,
            );
        };
        let ox = origin
            .get_int(0)
            .map(|z| crate::vm::ops::to_long(&z.deref()))
            .unwrap_or(-1);
        let oy = origin
            .get_int(1)
            .map(|z| crate::vm::ops::to_long(&z.deref()))
            .unwrap_or(-1);
        if ox < 0 || ox as usize >= width {
            return throw_class(
                vm,
                "ImagickKernelException",
                &format!("origin_x for matrix is outside bounds of columns: {ox}"),
                5,
            );
        }
        if oy < 0 || oy as usize >= height {
            return throw_class(
                vm,
                "ImagickKernelException",
                &format!("origin_y for matrix is outside bounds of rows: {oy}"),
                5,
            );
        }
        (ox as usize, oy as usize)
    } else if width.is_multiple_of(2) || height.is_multiple_of(2) {
        return throw_class(
            vm,
            "ImagickKernelException",
            "For kernels with even numbered rows or columns, the origin position must be specified.",
            5,
        );
    } else {
        ((width - 1) / 2, (height - 1) / 2)
    };
    let k = unsafe {
        ffi::phprs_kernel_from_values(values.as_ptr(), width, height, origin_x, origin_y)
    };
    if k.is_null() {
        throw_class(
            vm,
            "ImagickKernelException",
            "Failed to create kernel from matrix",
            5,
        )
    } else {
        wand::new_kernel(vm, k)
    }
}
pub(super) fn imagickkernel_getmatrix(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(k) = wand::kernel_ptr(vm, true) else {
        return Zval::Null;
    };
    let w = unsafe { ffi::phprs_kernel_width(k) };
    let h = unsafe { ffi::phprs_kernel_height(k) };
    let mut out = ZArray::new();
    let mut i = 0u64;
    for _ in 0..h {
        let mut row = ZArray::new();
        for _ in 0..w {
            let v = unsafe { ffi::phprs_kernel_value(k, i) };
            if v.is_nan() {
                row.push(Zval::Bool(false));
            } else {
                row.push(Zval::Double(v));
            }
            i += 1;
        }
        out.push(Zval::arr(row));
    }
    Zval::arr(out)
}
pub(super) fn imagickkernel_scale(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(k) = wand::kernel_ptr(vm, true) else {
        return Zval::Null;
    };
    let scale = float_arg(args, 0, 1.0);
    let flags = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        int_arg(args, 1, 0) as i32
    } else {
        0
    };
    unsafe {
        ffi::phprs_scale_kernel(k, scale, flags);
    }
    Zval::Null
}
pub(super) fn imagickkernel_addunitykernel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(k) = wand::kernel_ptr(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::phprs_unity_add_kernel(k, float_arg(args, 0, 0.0));
    }
    Zval::Null
}
pub(super) fn imagickkernel_addkernel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(kernel) = wand::kernel_ptr(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(o) = arg(args, 0) else {
        return throw_class(
            vm,
            "ImagickKernelException",
            "ImagickKernel object required",
            5,
        );
    };
    let Some(add) = wand::kernel_of_obj(&o) else {
        return throw_class(
            vm,
            "ImagickKernelException",
            "ImagickKernel object required",
            5,
        );
    };
    if add.is_null() {
        return throw_class(
            vm,
            "ImagickKernelException",
            "ImagickKernel is empty, cannot be used",
            5,
        );
    }
    unsafe {
        ffi::phprs_kernel_append(kernel, add);
    }
    Zval::Null
}

pub(super) fn imagickkernel_separate(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(k) = wand::kernel_ptr(vm, true) else {
        return Zval::Null;
    };
    let mut arr = ZArray::new();
    let mut cur = k;
    while !cur.is_null() {
        arr.push(wand::new_kernel(vm, unsafe {
            ffi::phprs_clone_kernel_single(cur)
        }));
        cur = unsafe { ffi::phprs_kernel_next(cur) };
    }
    Zval::arr(arr)
}
