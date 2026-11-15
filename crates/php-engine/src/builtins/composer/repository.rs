//! Optional name index for the pinned Composer package repository.

use sha2::{Digest, Sha256};

pub(super) fn patch_repository(filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    const SOURCE_DIGEST: [u8; 32] = [
        0xa9, 0x55, 0x52, 0xc2, 0x5b, 0x28, 0x9c, 0x7b, 0x89, 0x0e, 0xa0, 0x4b, 0x5e, 0xdb, 0x82,
        0x29, 0xd6, 0xf2, 0x63, 0xfe, 0x46, 0x4c, 0x2a, 0x67, 0xcd, 0x95, 0x12, 0x1c, 0xf6, 0x53,
        0xe4, 0x44,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/Composer/Repository/ArrayRepository.php")
        || std::env::var("PHP_RS_COMPOSER_PACKAGE_INDEX").as_deref() != Ok("1")
        || Sha256::digest(source).as_slice() != SOURCE_DIGEST
    {
        return None;
    }

    let selector = concat!(
        " if (\\function_exists('get_class') && \\function_exists('ksort')",
        " && \\get_class($this) === PackageRepository::class) {",
        " if ($this->phpRsPackagesByName === null) { $this->phpRsPackagesByName = [];",
        " foreach ($packages as $index => $package) {",
        " if (\\get_class($package) !== CompletePackage::class) { $this->phpRsPackagesByName = false; break; }",
        " $this->phpRsPackagesByName[$package->getName()][$index] = $package; } }",
        " if ($this->phpRsPackagesByName !== false) { $packages = [];",
        " foreach ($packageNameMap as $name => $_) { $packages += $this->phpRsPackagesByName[$name] ?? []; }",
        " \\ksort($packages); } }",
    );

    // Keep the upstream loop, including the alias and stability logic. The
    // cached index only selects its input, restoring repository order even
    // when the request lists packages in a different order.
    let updates: [(&[u8], &[u8]); 4] = [
        (
            b"protected $packageMap = null;",
            b" private $phpRsPackagesByName = null;",
        ),
        (b"$packages = $this->getPackages();\n\n$result = [];", b""),
        (
            b"$this->packageMap = null;",
            b" $this->phpRsPackagesByName = null;",
        ),
        (
            b"$this->packageMap = null;",
            b" $this->phpRsPackagesByName = null;",
        ),
    ];
    let mut patched = Vec::with_capacity(source.len() + selector.len() + 150);
    let mut remaining = source;
    for (index, (needle, suffix)) in updates.into_iter().enumerate() {
        let position = memchr::memmem::find(remaining, needle)?;
        let end = position + needle.len();
        if index == 1 {
            let after_packages = position + b"$packages = $this->getPackages();".len();
            patched.extend_from_slice(&remaining[..after_packages]);
            patched.extend_from_slice(selector.as_bytes());
            patched.extend_from_slice(&remaining[after_packages..end]);
        } else {
            patched.extend_from_slice(&remaining[..end]);
            patched.extend_from_slice(suffix);
        }
        remaining = &remaining[end..];
    }
    patched.extend_from_slice(remaining);
    Some(patched)
}
