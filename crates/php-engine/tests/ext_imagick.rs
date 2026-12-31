#![cfg(all(not(target_os = "wasi"), feature = "ext-imagick"))]

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn imagick_metadata_and_classes() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('imagick'));
        var_dump(class_exists('Imagick'));
        var_dump(class_exists('ImagickDraw'));
        var_dump(class_exists('ImagickPixel'));
        var_dump(class_exists('ImagickPixelIterator'));
        var_dump(class_exists('ImagickKernel'));
        var_dump(class_exists('ImagickException'));
        var_dump(Imagick::IMAGICK_EXTVER);
        $v = Imagick::getVersion();
        var_dump(isset($v['versionString']));
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("3.8.1"), "{out}");
}

#[test]
fn imagick_create_resize_blob() {
    let out = run_php(
        r#"<?php
        $im = new Imagick();
        $im->newImage(32, 16, 'red', 'png');
        var_dump($im->getImageWidth(), $im->getImageHeight());
        $im->resizeImage(16, 8, Imagick::FILTER_LANCZOS, 1);
        var_dump($im->getImageWidth(), $im->getImageHeight());
        $blob = $im->getImageBlob();
        var_dump(strlen($blob) > 8);
        "#,
    );
    assert!(out.contains("int(32)"), "{out}");
    assert!(out.contains("int(16)"), "{out}");
    assert!(out.contains("int(8)"), "{out}");
    assert!(out.contains("bool(true)"), "{out}");
}

#[test]
fn imagick_identify_and_pixel_color() {
    let out = run_php(
        r#"<?php
        $im = new Imagick();
        $im->newImage(8, 8, 'white', 'png');
        $id = $im->identifyImage();
        var_dump($id['format']);
        $c = $im->getImagePixelColor(0, 0)->getColor();
        var_dump($c['r'], $c['a']);
        "#,
    );
    assert!(out.contains("PNG (Portable Network Graphics)"), "{out}");
    assert!(out.contains("int(255)"), "{out}");
    assert!(out.contains("int(1)"), "{out}");
}

#[test]
fn imagick_properties_quantum_and_iterator() {
    let out = run_php(
        r#"<?php
        $im = new Imagick();
        $im->newPseudoImage(6, 3, 'XC:red');
        $im->setImageFormat('png');
        var_dump($im->width, $im->height, $im->format);
        $q = (new ImagickPixel('red'))->getColorQuantum();
        var_dump($q['r'] > 0);
        $rows = 0;
        foreach ($im->getPixelIterator() as $row) { $rows++; }
        var_dump($rows);
        "#,
    );
    assert!(out.contains("int(6)"), "{out}");
    assert!(out.contains("int(3)"), "{out}");
    assert!(out.contains("png"), "{out}");
    assert!(out.contains("bool(true)"), "{out}");
}
