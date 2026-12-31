//! PECL imagick 3.8.1 over system ImageMagick MagickWand.

#![allow(unsafe_code)]

mod ffi;
mod generated;
mod methods;
mod progress;
mod properties;
mod wand;

use crate::builtins::classes::ObjectHandlers;
use crate::builtins::ext_kit::{info_rows, ini};
use crate::extension::{ExtensionDefinition, IniAccess, IniDefinition};

const INI: &[IniDefinition] = &[
    ini("imagick.locale_fix", "0", IniAccess::ALL),
    ini("imagick.skip_version_check", "0", IniAccess::ALL),
    ini("imagick.progress_monitor", "0", IniAccess::SYSTEM),
    ini("imagick.set_single_thread", "1", IniAccess::SYSTEM),
    ini("imagick.shutdown_sleep_count", "10", IniAccess::ALL),
    ini("imagick.allow_zero_dimension_images", "0", IniAccess::ALL),
];

fn phpinfo() -> crate::extension::InfoRows {
    ffi::ensure_init();
    let mut formats_n = 0usize;
    let list = unsafe { ffi::phprs_query_formats(c"*".as_ptr(), &mut formats_n) };
    let mut formats = Vec::new();
    if !list.is_null() {
        for i in 0..formats_n {
            let item = unsafe { *list.add(i) };
            if let Some(bytes) = ffi::take_c_string(item) {
                formats.push(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        unsafe {
            ffi::MagickRelinquishMemory(list as _);
        }
    }
    info_rows(&[
        ("imagick module", "enabled"),
        ("imagick module version", "3.8.1"),
        (
            "imagick classes",
            "Imagick, ImagickDraw, ImagickPixel, ImagickPixelIterator, ImagickKernel",
        ),
        (
            "Imagick compiled with ImageMagick version",
            &ffi::version_string(),
        ),
        (
            "Imagick using ImageMagick library version",
            &ffi::version_string(),
        ),
        ("ImageMagick copyright", &ffi::copyright()),
        ("ImageMagick release date", &ffi::release_date()),
        (
            "ImageMagick number of supported formats: ",
            &formats_n.to_string(),
        ),
        ("ImageMagick supported formats", &formats.join(", ")),
    ])
}

static IMAGICK_HANDLERS: ObjectHandlers = ObjectHandlers {
    read_property: Some(properties::read_property),
    ..ObjectHandlers::NONE
};

static CLASS_OBJECT_HANDLERS: &[(&crate::builtins::BuiltinClass, &ObjectHandlers)] =
    &[(generated::IMAGICK_CLASS, &IMAGICK_HANDLERS)];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("imagick")
    .with_version(|| "3.8.1")
    .with_info(|_, _| phpinfo())
    .with_ini(INI)
    .with_classes(generated::CLASSES)
    .with_object_handlers(CLASS_OBJECT_HANDLERS);
