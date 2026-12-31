// ImagickPixel and ImagickPixelIterator methods. Included from methods.rs.

// ---- ImagickPixel ----------------------------------------------------------

pub(super) fn imagickpixel___construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if let Some(this) = vm.this() {
        this.native::<super::wand::PixelData, _>(|d| {
            if d.wand.is_null() {
                d.wand = unsafe { ffi::NewPixelWand() };
            }
        });
    }
    let Some(wand) = wand::pixel_wand(vm, false) else {
        return Zval::Null;
    };
    if has_arg(args, 0)
        && let Zval::Str(s) = arg(args, 0)
    {
        let Some(c) = c_path(s.as_bytes()) else {
            return throw_class(vm, "ImagickPixelException", "Unrecognized color string", 4);
        };
        if unsafe { ffi::PixelSetColor(wand, c.as_ptr()) } == 0 {
            return throw_class(vm, "ImagickPixelException", "Unrecognized color string", 4);
        }
    }
    Zval::Null
}
pub(super) fn imagickpixel_clear(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::ClearPixelWand(wand);
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixel_destroy(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagickpixel_clear(vm, a)
}
pub(super) fn imagickpixel_setcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let s = str_arg(args, 0);
    let Some(c) = c_path(s.as_bytes()) else {
        return throw_class(vm, "ImagickPixelException", "Unrecognized color string", 4);
    };
    if unsafe { ffi::PixelSetColor(wand, c.as_ptr()) } == 0 {
        throw_class(vm, "ImagickPixelException", "Unrecognized color string", 4)
    } else {
        Zval::Bool(true)
    }
}
pub(super) fn imagickpixel_getcolorasstring(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    owned_magick_string(vm, unsafe { ffi::PixelGetColorAsString(wand) })
}
pub(super) fn imagickpixel_getcolorcount(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::PixelGetColorCount(wand) } as i64)
}
pub(super) fn imagickpixel_setcolorcount(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::PixelSetColorCount(wand, int_arg(args, 0, 0).max(0) as usize);
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixel_getcolor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let mode = int_arg(args, 0, 0);
    let mut a = ZArray::new();
    let red = unsafe { ffi::PixelGetRed(wand) };
    let green = unsafe { ffi::PixelGetGreen(wand) };
    let blue = unsafe { ffi::PixelGetBlue(wand) };
    let alpha = unsafe { ffi::phprs_PixelGetAlpha(wand) };
    let round_byte = |v: f64| {
        let scaled = v * 255.0;
        if scaled > 0.0 {
            (scaled + 0.5) as i64
        } else {
            (scaled - 0.5) as i64
        }
    };
    match mode {
        1 => {
            ext_kit::put(&mut a, "r", Zval::Double(red));
            ext_kit::put(&mut a, "g", Zval::Double(green));
            ext_kit::put(&mut a, "b", Zval::Double(blue));
            ext_kit::put(&mut a, "a", Zval::Double(alpha));
        }
        2 => {
            ext_kit::put(&mut a, "r", Zval::Long(round_byte(red)));
            ext_kit::put(&mut a, "g", Zval::Long(round_byte(green)));
            ext_kit::put(&mut a, "b", Zval::Long(round_byte(blue)));
            ext_kit::put(&mut a, "a", Zval::Long(round_byte(alpha)));
        }
        _ => {
            ext_kit::put(&mut a, "r", Zval::Long(round_byte(red)));
            ext_kit::put(&mut a, "g", Zval::Long(round_byte(green)));
            ext_kit::put(&mut a, "b", Zval::Long(round_byte(blue)));
            ext_kit::put(&mut a, "a", Zval::Long(alpha as i64));
        }
    }
    Zval::arr(a)
}
fn quantum_zval(v: f64) -> Zval {
    if ffi::hdri_enabled() {
        Zval::Double(v)
    } else {
        Zval::Long(v.round() as i64)
    }
}
pub(super) fn imagickpixel_getcolorquantum(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    ext_kit::put(
        &mut a,
        "r",
        quantum_zval(unsafe { ffi::phprs_PixelGetRedQuantum(wand) }),
    );
    ext_kit::put(
        &mut a,
        "g",
        quantum_zval(unsafe { ffi::phprs_PixelGetGreenQuantum(wand) }),
    );
    ext_kit::put(
        &mut a,
        "b",
        quantum_zval(unsafe { ffi::phprs_PixelGetBlueQuantum(wand) }),
    );
    ext_kit::put(
        &mut a,
        "a",
        quantum_zval(unsafe { ffi::phprs_PixelGetAlphaQuantum(wand) }),
    );
    Zval::arr(a)
}
fn color_value(wand: *mut PixelWand, color: i64, quantum: bool) -> f64 {
    unsafe {
        match color {
            11 => {
                if quantum {
                    ffi::phprs_PixelGetBlackQuantum(wand)
                } else {
                    ffi::PixelGetBlack(wand)
                }
            }
            12 => {
                if quantum {
                    ffi::phprs_PixelGetBlueQuantum(wand)
                } else {
                    ffi::PixelGetBlue(wand)
                }
            }
            13 => {
                if quantum {
                    ffi::phprs_PixelGetCyanQuantum(wand)
                } else {
                    ffi::PixelGetCyan(wand)
                }
            }
            14 => {
                if quantum {
                    ffi::phprs_PixelGetGreenQuantum(wand)
                } else {
                    ffi::PixelGetGreen(wand)
                }
            }
            15 => {
                if quantum {
                    ffi::phprs_PixelGetRedQuantum(wand)
                } else {
                    ffi::PixelGetRed(wand)
                }
            }
            16 => {
                if quantum {
                    ffi::phprs_PixelGetYellowQuantum(wand)
                } else {
                    ffi::PixelGetYellow(wand)
                }
            }
            17 => {
                if quantum {
                    ffi::phprs_PixelGetMagentaQuantum(wand)
                } else {
                    ffi::PixelGetMagenta(wand)
                }
            }
            18 => {
                if quantum {
                    ffi::phprs_PixelGetAlphaQuantum(wand)
                } else {
                    ffi::phprs_PixelGetAlpha(wand)
                }
            }
            19 => ffi::PixelGetFuzz(wand),
            _ => 0.0,
        }
    }
}
pub(super) fn imagickpixel_getcolorvalue(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    Zval::Double(color_value(wand, int_arg(args, 0, 0), false))
}
pub(super) fn imagickpixel_getcolorvaluequantum(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    Zval::Double(color_value(wand, int_arg(args, 0, 0), true))
}
pub(super) fn imagickpixel_setcolorvalue(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let color = int_arg(args, 0, 0);
    let v = float_arg(args, 1, 0.0);
    unsafe {
        match color {
            11 => ffi::PixelSetBlack(wand, v),
            12 => ffi::PixelSetBlue(wand, v),
            13 => ffi::PixelSetCyan(wand, v),
            14 => ffi::PixelSetGreen(wand, v),
            15 => ffi::PixelSetRed(wand, v),
            16 => ffi::PixelSetYellow(wand, v),
            17 => ffi::PixelSetMagenta(wand, v),
            18 => ffi::phprs_PixelSetAlpha(wand, v),
            19 => ffi::PixelSetFuzz(wand, v),
            _ => {}
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixel_setcolorvaluequantum(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagickpixel_setcolorvalue(vm, args)
}
pub(super) fn imagickpixel_gethsl(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let mut h = 0.0;
    let mut s = 0.0;
    let mut l = 0.0;
    unsafe {
        ffi::PixelGetHSL(wand, &mut h, &mut s, &mut l);
    }
    let mut a = ZArray::new();
    ext_kit::put(&mut a, "hue", Zval::Double(h));
    ext_kit::put(&mut a, "saturation", Zval::Double(s));
    ext_kit::put(&mut a, "luminosity", Zval::Double(l));
    Zval::arr(a)
}
pub(super) fn imagickpixel_sethsl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::PixelSetHSL(
            wand,
            float_arg(args, 0, 0.0),
            float_arg(args, 1, 0.0),
            float_arg(args, 2, 0.0),
        );
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixel_getindex(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::phprs_PixelGetIndex(wand) } as i64)
}
pub(super) fn imagickpixel_setindex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    unsafe {
        ffi::phprs_PixelSetIndex(wand, float_arg(args, 0, 0.0));
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixel_ispixelsimilar(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let fuzz = float_arg(args, 1, 0.0) * ffi::quantum_range_long() as f64;
    Zval::Bool(unsafe { ffi::IsPixelWandSimilar(wand, other.wand, fuzz) } != 0)
}
pub(super) fn imagickpixel_ispixelsimilarquantum(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let Some(other) = pixel_from_zval(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let fuzz = float_arg(args, 1, 0.0);
    Zval::Bool(unsafe { ffi::IsPixelWandSimilar(wand, other.wand, fuzz) } != 0)
}
pub(super) fn imagickpixel_issimilar(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    imagickpixel_ispixelsimilarquantum(vm, args)
}

// ---- ImagickPixelIterator --------------------------------------------------

fn init_iterator(
    vm: &mut Vm,
    imagick: &Zval,
    region: Option<(isize, isize, usize, usize)>,
) -> Zval {
    let Zval::Obj(o) = imagick else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    let Some(wand) = wand::wand_of_obj(o) else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    if unsafe { ffi::MagickGetNumberImages(wand) } == 0 {
        return throw_imagick(vm, "Can not process empty Imagick object", 1);
    }
    let it = unsafe {
        match region {
            Some((x, y, c, r)) => ffi::NewPixelRegionIterator(wand, x, y, c, r),
            None => ffi::NewPixelIterator(wand),
        }
    };
    if it.is_null() {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Can not allocate ImagickPixelIterator",
            3,
        );
    }
    if let Some(this) = vm.this() {
        this.native::<super::wand::IteratorData, _>(|d| {
            if !d.wand.is_null() {
                unsafe {
                    ffi::DestroyPixelIterator(d.wand);
                }
            }
            d.wand = it;
            d.initialized = true;
        });
        return Zval::Bool(true);
    }
    wand::new_iterator(vm, it)
}

pub(super) fn imagickpixeliterator___construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    init_iterator(vm, &arg(args, 0), None)
}
pub(super) fn imagickpixeliterator_newpixeliterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    vm.error(
        8192,
        "ImagickPixelIterator::newPixelIterator is deprecated. ImagickPixelIterator::getPixelIterator should be used instead",
    );
    init_iterator(vm, &arg(args, 0), None)
}
pub(super) fn imagickpixeliterator_newpixelregioniterator(
    vm: &mut Vm,
    args: &mut CallArgs,
) -> Zval {
    init_iterator(
        vm,
        &arg(args, 0),
        Some((
            int_arg(args, 1, 0) as isize,
            int_arg(args, 2, 0) as isize,
            int_arg(args, 3, 0).max(0) as usize,
            int_arg(args, 4, 0).max(0) as usize,
        )),
    )
}
pub(super) fn imagickpixeliterator_getpixeliterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    let Some(wand) = wand::wand_of_obj(&o) else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    let it = unsafe { ffi::NewPixelIterator(wand) };
    if it.is_null() {
        throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Can not allocate ImagickPixelIterator",
            3,
        )
    } else {
        wand::new_iterator(vm, it)
    }
}
pub(super) fn imagickpixeliterator_getpixelregioniterator(
    vm: &mut Vm,
    args: &mut CallArgs,
) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    let Some(wand) = wand::wand_of_obj(&o) else {
        return throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Invalid Imagick object passed",
            3,
        );
    };
    let it = unsafe {
        ffi::NewPixelRegionIterator(
            wand,
            int_arg(args, 1, 0) as isize,
            int_arg(args, 2, 0) as isize,
            int_arg(args, 3, 0).max(0) as usize,
            int_arg(args, 4, 0).max(0) as usize,
        )
    };
    if it.is_null() {
        throw_class(
            vm,
            "ImagickPixelIteratorException",
            "Can not allocate ImagickPixelIterator",
            3,
        )
    } else {
        wand::new_iterator(vm, it)
    }
}
pub(super) fn imagickpixeliterator_clear(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(this) = vm.this() {
        this.native::<super::wand::IteratorData, _>(|d| {
            if !d.wand.is_null() {
                unsafe {
                    ffi::ClearPixelIterator(d.wand);
                }
            }
        });
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixeliterator_destroy(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagickpixeliterator_clear(vm, a)
}
pub(super) fn imagickpixeliterator_rewind(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(it) = wand::iterator_wand(vm, false) {
        unsafe {
            ffi::PixelResetIterator(it);
        }
    }
    Zval::Null
}
pub(super) fn imagickpixeliterator_resetiterator(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagickpixeliterator_rewind(vm, a);
    Zval::Bool(true)
}
pub(super) fn imagickpixeliterator_next(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(it) = wand::iterator_wand(vm, false) {
        let mut n = 0usize;
        unsafe {
            ffi::phprs_next_iterator_row(it, &mut n);
        }
    }
    Zval::Null
}
pub(super) fn imagickpixeliterator_getiteratorrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(it) = wand::iterator_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::PixelGetIteratorRow(it) } as i64)
}
pub(super) fn imagickpixeliterator_key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagickpixeliterator_getiteratorrow(vm, a)
}
fn iterator_row(vm: &mut Vm, which: u8) -> Zval {
    let Some(it) = wand::iterator_wand(vm, false) else {
        return Zval::Null;
    };
    let mut n = 0usize;
    let row = unsafe {
        match which {
            0 => ffi::phprs_current_iterator_row(it, &mut n),
            1 => ffi::phprs_next_iterator_row(it, &mut n),
            _ => ffi::phprs_previous_iterator_row(it, &mut n),
        }
    };
    if row.is_null() {
        return Zval::Null;
    }
    let mut arr = ZArray::new();
    for i in 0..n {
        let pw = unsafe { *row.add(i) };
        arr.push(wand::new_pixel(vm, pw, true));
    }
    Zval::arr(arr)
}
pub(super) fn imagickpixeliterator_getcurrentiteratorrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    iterator_row(vm, 0)
}
pub(super) fn imagickpixeliterator_current(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    imagickpixeliterator_getcurrentiteratorrow(vm, a)
}
pub(super) fn imagickpixeliterator_getnextiteratorrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    iterator_row(vm, 1)
}
pub(super) fn imagickpixeliterator_getpreviousiteratorrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    iterator_row(vm, 2)
}
pub(super) fn imagickpixeliterator_setiteratorfirstrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(it) = wand::iterator_wand(vm, false) {
        unsafe {
            ffi::PixelSetFirstIteratorRow(it);
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixeliterator_setiteratorlastrow(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(it) = wand::iterator_wand(vm, false) {
        unsafe {
            ffi::PixelSetLastIteratorRow(it);
        }
    }
    Zval::Bool(true)
}
pub(super) fn imagickpixeliterator_setiteratorrow(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(it) = wand::iterator_wand(vm, false) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::PixelSetIteratorRow(it, int_arg(args, 0, 0) as isize) } != 0)
}
pub(super) fn imagickpixeliterator_synciterator(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(it) = wand::iterator_wand(vm, false) else {
        return Zval::Null;
    };
    bool_status_iterator(
        vm,
        it,
        unsafe { ffi::PixelSyncIterator(it) },
        "Unable to sync iterator",
    )
}
pub(super) fn imagickpixeliterator_valid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(it) = wand::iterator_wand(vm, false) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::phprs_pixel_iterator_valid(it) } != 0)
}

pub(super) fn imagickpixel_setcolorfrompixel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(wand) = wand::pixel_wand(vm, true) else {
        return Zval::Null;
    };
    let Zval::Obj(o) = arg(args, 0) else {
        return throw_class(
            vm,
            "ImagickPixelException",
            "ImagickPixel object required",
            4,
        );
    };
    let Some(src) = wand::pixel_of_obj(&o) else {
        return throw_class(
            vm,
            "ImagickPixelException",
            "ImagickPixel object required",
            4,
        );
    };
    unsafe {
        ffi::PixelSetColorFromWand(wand, src);
    }
    Zval::Bool(true)
}
