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

    let select_packages = concat!(
        "$packages = $this->getPackages();",
        " if (\\function_exists('get_class') && \\function_exists('ksort')",
        " && \\get_class($this) === PackageRepository::class) {",
        " if ($this->phpRsPackageIndex === null) { $byName = []; $aliasesByName = [];",
        " foreach ($packages as $index => $package) { $class = \\get_class($package);",
        " if ($class !== CompletePackage::class && $class !== AliasPackage::class",
        " && $class !== CompleteAliasPackage::class) { $this->phpRsPackageIndex = false; break; }",
        " $name = $package->getName();",
        " if ($class === AliasPackage::class || $class === CompleteAliasPackage::class) {",
        " $base = $package->getAliasOf(); $baseClass = \\get_class($base);",
        " if (($baseClass !== CompletePackage::class && $baseClass !== AliasPackage::class",
        " && $baseClass !== CompleteAliasPackage::class) || $base->getName() !== $name) {",
        " $this->phpRsPackageIndex = false; break; }",
        " $aliasesByName[$name][$index] = $package; }",
        " $byName[$name][$index] = $package; }",
        " $this->phpRsPackageIndex ??= [$byName, $aliasesByName]; }",
        " if ($this->phpRsPackageIndex !== false) { [$byName, $aliasesByName] = $this->phpRsPackageIndex;",
        " $packages = []; $indexedAliases = []; foreach ($packageNameMap as $name => $_) {",
        " $packages += $byName[$name] ?? []; $indexedAliases += $aliasesByName[$name] ?? []; }",
        " \\ksort($packages); \\ksort($indexedAliases); } }",
        "\n\n$result = [];",
    );

    // Both loops still belong to Composer. Their inputs retain repository
    // order. A match can add only same-name aliases (including chains) when
    // each indexed alias has an ordinary, same-name base.
    let updates: [(&[u8], &[u8]); 5] = [
        (
            b"protected $packageMap = null;",
            b"protected $packageMap = null; private $phpRsPackageIndex = null;",
        ),
        (
            b"$packages = $this->getPackages();\n\n$result = [];",
            select_packages.as_bytes(),
        ),
        (
            b"foreach ($packages as $package) {\nif ($package instanceof AliasPackage) {",
            b"foreach (($indexedAliases ?? $packages) as $package) {\nif ($package instanceof AliasPackage) {",
        ),
        (
            b"$this->packageMap = null;",
            b"$this->packageMap = null; $this->phpRsPackageIndex = null;",
        ),
        (
            b"$this->packageMap = null;",
            b"$this->packageMap = null; $this->phpRsPackageIndex = null;",
        ),
    ];
    let mut patched = Vec::with_capacity(source.len() + select_packages.len() + 150);
    let mut remaining = source;
    for (needle, replacement) in updates {
        let position = memchr::memmem::find(remaining, needle)?;
        patched.extend_from_slice(&remaining[..position]);
        patched.extend_from_slice(replacement);
        remaining = &remaining[position + needle.len()..];
    }
    patched.extend_from_slice(remaining);
    Some(patched)
}
