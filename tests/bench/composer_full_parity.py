#!/usr/bin/env python3
"""Comprehensive differential parity suite for built-in php-rs Composer vs Composer 2.11.2."""

import argparse
import bz2
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import lzma
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import threading
import time
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", default=Path("target/release/php-rs"), type=Path)
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    php_rs_bin = str(args.php_rs.resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="composer-full-parity-") as tmp:
        root = Path(tmp).resolve()
        env = {k: v for k, v in os.environ.items() if not k.startswith("COMPOSER")}
        env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_DISABLE_NETWORK="1")
        verify_non_zip_dists(root, official, native, args.php, env)
        verify_canonical_lock_and_phpunit_proxy(root, official, native, env)
        verify_download_hooks(root, official, native, env)
        verify_custom_installers(root, official, native, php_rs_bin, env)
        verify_plugin_apis_and_commands(root, official, native, env)
        verify_recursive_hook_no_deadlock(root, official, native, env)
        verify_aliases_pins_and_solver_diagnostics(root, official, native, env)
        verify_cli_commands_and_completion(root, official, native, env)
        verify_interactive_plugin_auth(root, official, native, env)
        verify_diagnose_and_cache_gc(root, official, native, env)
        verify_real_world_framework_regressions(root, official, native, php_rs_bin, env)
        verify_indicatif_progress_bar(root, native, env)
        print("ALL FULL PARITY CHECKS PASSED!")


def run_cmd(cmd, cwd, env, expected=0, input_text=None, timeout=20):
    res = subprocess.run(
        cmd, cwd=cwd, env=env, input=input_text, capture_output=True, text=True, timeout=timeout
    )
    assert res.returncode == expected, (
        f"Command {cmd} failed: rc={res.returncode} (expected {expected})\n"
        f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}"
    )
    return res


def make_zip(path, files):
    with zipfile.ZipFile(path, "w") as zf:
        for name, content in files.items():
            zf.writestr(name, content)


def make_tar(path, files, mode="w"):
    with tarfile.open(path, mode) as tf:
        for name, content in files.items():
            data = content.encode() if isinstance(content, str) else content
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o644
            tf.addfile(info, io.BytesIO(data))


def verify_non_zip_dists(root, official, native, php_bin, env):
    base = root / "non-zip"
    base.mkdir()
    dists = base / "dists"
    dists.mkdir()

    tar_plain = dists / "plain.tar"
    make_tar(tar_plain, {"pkg/src/Plain.php": "<?php return 'plain-tar';\n"}, "w")

    tar_gz = dists / "gzipped.tar.gz"
    make_tar(tar_gz, {"pkg/src/TarGz.php": "<?php return 'tar-gz';\n"}, "w:gz")

    tar_bz2 = dists / "bzipped.tar.bz2"
    make_tar(tar_bz2, {"pkg/src/TarBz2.php": "<?php return 'tar-bz2';\n"}, "w:bz2")

    tar_xz = dists / "xzipped.tar.xz"
    make_tar(tar_xz, {"pkg/src/TarXz.php": "<?php return 'tar-xz';\n"}, "w:xz")

    gz_file = dists / "single.txt.gz"
    with gzip.open(gz_file, "wb") as f:
        f.write(b"gzip-single-payload")

    raw_file = dists / "single-asset.txt"
    raw_file.write_text("raw-file-payload")

    phar_file = dists / "sample.phar"
    run_cmd(
        [
            php_bin,
            "-d",
            "phar.readonly=0",
            "-r",
            f"$p = new Phar({json.dumps(str(phar_file))});"
            "$p->addFromString('pkg/src/PharMod.php', '<?php return \"phar-ok\";');"
            "$p->setStub('<?php __HALT_COMPILER();');",
        ],
        base,
        env,
    )

    packages = [
        {"name": "dist/tar", "version": "1.0.0", "dist": {"type": "tar", "url": tar_plain.as_uri()}},
        {"name": "dist/targz", "version": "1.0.0", "dist": {"type": "tar", "url": tar_gz.as_uri()}},
        {"name": "dist/tarbz2", "version": "1.0.0", "dist": {"type": "tar", "url": tar_bz2.as_uri()}},
        {"name": "dist/tarxz", "version": "1.0.0", "dist": {"type": "xz", "url": tar_xz.as_uri()}},
        {"name": "dist/gzip", "version": "1.0.0", "dist": {"type": "gzip", "url": gz_file.as_uri()}},
        {"name": "dist/file", "version": "1.0.0", "dist": {"type": "file", "url": raw_file.as_uri()}},
        {"name": "dist/phar", "version": "1.0.0", "dist": {"type": "phar", "url": phar_file.as_uri()}},
    ]
    manifest = {
        "name": "fixture/non-zip",
        "require": {p["name"]: "1.0.0" for p in packages},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
    }
    flags = ["--no-plugins", "--no-scripts", "--no-interaction", "--no-ansi"]

    # Official Composer + native php-rs side by side on tar/tar.gz/tar.bz2/xz/gzip/file/phar
    for label, cmd in (("official", official), ("native", native)):
        proj = base / label
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        local_env = dict(env, COMPOSER_CACHE_DIR=str(proj / "cache"))
        run_cmd([*cmd, "update", "--no-audit", *flags], proj, local_env)
        assert (proj / "vendor/dist/tar/src/Plain.php").read_text() == "<?php return 'plain-tar';\n"
        assert (proj / "vendor/dist/targz/src/TarGz.php").read_text() == "<?php return 'tar-gz';\n"
        assert (proj / "vendor/dist/tarbz2/src/TarBz2.php").read_text() == "<?php return 'tar-bz2';\n"
        assert (proj / "vendor/dist/tarxz/src/TarXz.php").read_text() == "<?php return 'tar-xz';\n"
        assert (proj / "vendor/dist/gzip/single.txt").read_bytes() == b"gzip-single-payload"
        assert (proj / "vendor/dist/file/single-asset.txt").read_text() == "raw-file-payload"
        assert (proj / "vendor/dist/phar/src/PharMod.php").read_text() == '<?php return "phar-ok";'
        run_cmd([*cmd, "status", *flags], proj, local_env)

    # Verify native cache restore when source tar.gz is moved away
    proj_native = base / "native"
    shutil.rmtree(proj_native / "vendor")
    moved = dists / "gzipped.tar.gz.bak"
    tar_gz.rename(moved)
    try:
        run_cmd(
            [*native, "install", *flags],
            proj_native,
            dict(env, COMPOSER_CACHE_DIR=str(proj_native / "cache")),
        )
        assert (proj_native / "vendor/dist/targz/src/TarGz.php").read_text() == "<?php return 'tar-gz';\n"
    finally:
        moved.rename(tar_gz)
    print("1. Non-ZIP dists (tar, tar.gz, tar.bz2, tar.xz, gzip, file, phar) & cache restore matched")


def verify_canonical_lock_and_phpunit_proxy(root, official, native, env):
    base = root / "lock-and-phpunit"
    base.mkdir()
    archive = base / "phpunit.zip"
    make_zip(
        archive,
        {
            "phpunit/phpunit": "#!/usr/bin/env php\n<?php echo 'phpunit-ok:' . __FILE__ . \"\\n\";\n",
        },
    )
    manifest = {
        "name": "fixture/phpunit-lock",
        "require": {"phpunit/phpunit": "10.5.0"},
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": {
                    "name": "phpunit/phpunit",
                    "version": "10.5.0",
                    "type": "library",
                    "bin": ["phpunit"],
                    "dist": {"type": "zip", "url": archive.as_uri()},
                },
            },
        ],
    }
    flags = ["--no-plugins", "--no-scripts", "--no-interaction", "--no-ansi"]
    locks = {}
    proxies = {}
    for label, cmd in (("official", official), ("native", native)):
        proj = base / label
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        run_cmd(
            [*cmd, "update", "--no-audit", *flags],
            proj,
            dict(env, COMPOSER_CACHE_DIR=str(proj / "cache")),
        )
        locks[label] = (proj / "composer.lock").read_text()
        proxies[label] = (proj / "vendor/bin/phpunit").read_bytes()

    # Canonical lock formatting: byte-identical JSON structure, 4-space indentation, key ordering
    assert locks["native"] == locks["official"], (
        f"Lock formatting mismatch:\n--- OFFICIAL ---\n{locks['official']}\n--- NATIVE ---\n{locks['native']}"
    )
    # PHPUnit bin proxy byte-level parity!
    assert proxies["native"] == proxies["official"], (
        f"PHPUnit proxy mismatch:\n--- OFFICIAL ---\n{proxies['official'].decode()}\n"
        f"--- NATIVE ---\n{proxies['native'].decode()}"
    )
    print("2. Canonical composer.lock formatting & PHPUnit bin proxy byte-level parity matched")


def verify_download_hooks(root, official, native, env):
    base = root / "download-hooks"
    base.mkdir()

    # Build a target package ZIP served over local HTTP
    target_zip = base / "real-target.zip"
    make_zip(target_zip, {"pkg/hello.txt": "downloaded-via-hook"})
    target_bytes = target_zip.read_bytes()

    recorded_headers = []
    recorded_paths = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            recorded_paths.append(self.path)
            recorded_headers.append(dict(self.headers))
            if self.path == "/real-target.zip":
                self.send_response(200)
                self.send_header("Content-Type", "application/zip")
                self.send_header("Content-Length", str(len(target_bytes)))
                self.end_headers()
                self.wfile.write(target_bytes)
            elif self.path == "/real-packages.json":
                body = json.dumps(
                    {
                        "packages": {
                            "fixture/remote-meta": {
                                "1.0.0": {
                                    "name": "fixture/remote-meta",
                                    "version": "1.0.0",
                                    "type": "metapackage",
                                }
                            }
                        }
                    }
                ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        plugin_zip = base / "dl-plugin.zip"
        plugin_php = f"""<?php
namespace FixtureDlPlugin;
use Composer\\Composer;
use Composer\\EventDispatcher\\EventSubscriberInterface;
use Composer\\IO\\IOInterface;
use Composer\\Plugin\\PluginEvents;
use Composer\\Plugin\\PluginInterface;
use Composer\\Plugin\\PostFileDownloadEvent;
use Composer\\Plugin\\PreFileDownloadEvent;

class Plugin implements PluginInterface, EventSubscriberInterface
{{
    public function activate(Composer $composer, IOInterface $io): void {{}}
    public function deactivate(Composer $composer, IOInterface $io): void {{}}
    public function uninstall(Composer $composer, IOInterface $io): void {{}}

    public static function getSubscribedEvents(): array
    {{
        return [
            PluginEvents::PRE_FILE_DOWNLOAD => 'onPreDownload',
            PluginEvents::POST_FILE_DOWNLOAD => 'onPostDownload',
        ];
    }}

    public function onPreDownload(PreFileDownloadEvent $event): void
    {{
        $url = $event->getProcessedUrl();
        if (str_contains($url, 'placeholder-target.zip')) {{
            $event->setProcessedUrl('http://127.0.0.1:{port}/real-target.zip');
            $event->setCustomCacheKey('rewritten-target-key');
            $ctx = $event->getContext();
            if ($ctx instanceof \\Composer\\Package\\PackageInterface) {{
                $ctx->setTransportOptions(['http' => ['header' => ['X-Plugin-Hook: rewritten-pkg']]]);
            }}
            file_put_contents('dl-hooks.log', "pre:package:" . $event->getType() . "\\n", FILE_APPEND);
        }} elseif (str_contains($url, 'placeholder-packages.json')) {{
            $event->setProcessedUrl('http://127.0.0.1:{port}/real-packages.json');
            $event->setTransportOptions(['http' => ['header' => ['X-Plugin-Hook: rewritten-meta']]]);
            file_put_contents('dl-hooks.log', "pre:meta:" . $event->getType() . "\\n", FILE_APPEND);
        }}
    }}

    public function onPostDownload(PostFileDownloadEvent $event): void
    {{
        file_put_contents('dl-hooks.log', "post:" . $event->getType() . ":" . basename($event->getUrl()) . "\\n", FILE_APPEND);
    }}
}}
"""
        make_zip(plugin_zip, {"pkg/src/Plugin.php": plugin_php})

        # Part A: Same-command Wave-1 activation of plugin-modifies-downloads + package URL rewrite
        manifest = {
            "name": "fixture/dl-app",
            "require": {
                "fixture/dl-plugin": "1.0.0",
                "fixture/target": "1.0.0",
            },
            "config": {
                "allow-plugins": {"fixture/dl-plugin": True},
                "secure-http": False,
            },
            "repositories": [
                {"packagist.org": False},
                {
                    "type": "package",
                    "package": [
                        {
                            "name": "fixture/dl-plugin",
                            "version": "1.0.0",
                            "type": "composer-plugin",
                            "require": {"composer-plugin-api": "^2.0"},
                            "autoload": {"psr-4": {"FixtureDlPlugin\\": "src/"}},
                            "extra": {
                                "class": "FixtureDlPlugin\\Plugin",
                                "plugin-modifies-downloads": True,
                            },
                            "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                        },
                        {
                            "name": "fixture/target",
                            "version": "1.0.0",
                            "type": "library",
                            "dist": {
                                "type": "zip",
                                "url": f"http://127.0.0.1:{port}/placeholder-target.zip",
                            },
                        },
                    ],
                },
            ],
        }

        net_env = {k: v for k, v in env.items() if k != "COMPOSER_DISABLE_NETWORK"}
        flags = ["--no-scripts", "--no-interaction", "--no-ansi"]
        for label, cmd in (("official", official), ("native", native)):
            recorded_headers.clear()
            recorded_paths.clear()
            proj = base / f"pkg-{label}"
            proj.mkdir()
            (proj / "composer.json").write_text(json.dumps(manifest))
            local_env = dict(net_env, COMPOSER_CACHE_DIR=str(proj / "cache"))
            run_cmd([*cmd, "update", "--no-audit", *flags], proj, local_env)
            assert (proj / "vendor/fixture/target/hello.txt").read_text() == "downloaded-via-hook"
            log = (proj / "dl-hooks.log").read_text()
            assert "pre:package:package" in log, (label, log)
            assert "post:package:real-target.zip" in log, (label, log)
            assert any(h.get("X-Plugin-Hook") == "rewritten-pkg" for h in recorded_headers), (
                label,
                recorded_headers,
            )

        # Part B: Repository metadata pre-file-download & post-file-download on update
        meta_manifest = {
            "name": "fixture/meta-app",
            "require": {
                "fixture/dl-plugin": "1.0.0",
                "fixture/remote-meta": "1.0.0",
            },
            "config": {
                "allow-plugins": {"fixture/dl-plugin": True},
                "secure-http": False,
            },
            "repositories": [
                {"packagist.org": False},
                {
                    "type": "composer",
                    "url": f"http://127.0.0.1:{port}/placeholder-packages.json",
                },
                {
                    "type": "package",
                    "package": [
                        {
                            "name": "fixture/dl-plugin",
                            "version": "1.0.0",
                            "type": "composer-plugin",
                            "require": {"composer-plugin-api": "^2.0"},
                            "autoload": {"psr-4": {"FixtureDlPlugin\\": "src/"}},
                            "extra": {
                                "class": "FixtureDlPlugin\\Plugin",
                                "plugin-modifies-downloads": True,
                            },
                            "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                        }
                    ],
                },
            ],
        }
        # First install plugin, then add remote-meta so active plugin intercepts repository transfer!
        for label, cmd in (("official", official), ("native", native)):
            recorded_headers.clear()
            proj = base / f"meta-{label}"
            proj.mkdir()
            seed = dict(meta_manifest, require={"fixture/dl-plugin": "1.0.0"}, repositories=[meta_manifest["repositories"][0], meta_manifest["repositories"][2]])
            (proj / "composer.json").write_text(json.dumps(seed))
            local_env = dict(net_env, COMPOSER_CACHE_DIR=str(proj / "cache"))
            run_cmd([*cmd, "update", "--no-audit", *flags], proj, local_env)
            (proj / "composer.json").write_text(json.dumps(meta_manifest))
            run_cmd([*cmd, "update", "--no-audit", *flags], proj, local_env)
            log = (proj / "dl-hooks.log").read_text()
            assert "pre:meta:metadata" in log, (label, log)
            assert "post:metadata:real-packages.json" in log, (label, log)
            assert any(h.get("X-Plugin-Hook") == "rewritten-meta" for h in recorded_headers), (
                label,
                recorded_headers,
            )

        # Part C: secure-http enforcement AFTER URL rewrite to http://
        proj_sec = base / "sec-native"
        proj_sec.mkdir()
        sec_manifest = json.loads(json.dumps(manifest))
        sec_manifest["config"]["secure-http"] = True
        (proj_sec / "composer.json").write_text(json.dumps(sec_manifest))
        res = run_cmd(
            [*native, "update", "--no-audit", *flags],
            proj_sec,
            dict(net_env, COMPOSER_CACHE_DIR=str(proj_sec / "cache")),
            expected=1,
        )
        combined_sec = (res.stdout + res.stderr).lower()
        assert (
            "secure-http" in combined_sec
            or "https" in combined_sec
            or "transport policy" in combined_sec
        ), res.stderr
    finally:
        server.shutdown()
    print("3. Download hooks (pre/post-file-download for packages & metadata, Wave-1, headers, secure-http) matched")


def verify_custom_installers(root, official, native, php_rs_bin, env):
    base = root / "custom-installers"
    base.mkdir()

    installer_zip = base / "custom-installer.zip"
    make_zip(
        installer_zip,
        {
            "pkg/src/CustomInstaller.php": r"""<?php
namespace FixtureInstaller;
use Composer\Installer\LibraryInstaller;
use Composer\Package\PackageInterface;
use Composer\Repository\InstalledRepositoryInterface;

class CustomInstaller extends LibraryInstaller
{
    public function supports(string $packageType): bool
    {
        return $packageType === 'custom-module';
    }

    public function getInstallPath(PackageInterface $package): string
    {
        $parts = explode('/', $package->getPrettyName());
        return 'custom-modules/' . end($parts);
    }

    public function install(InstalledRepositoryInterface $repo, PackageInterface $package)
    {
        $res = parent::install($repo, $package);
        file_put_contents('installer-ops.log', 'install:' . $package->getPrettyName() . "\n", FILE_APPEND);
        return $res;
    }

    public function uninstall(InstalledRepositoryInterface $repo, PackageInterface $package)
    {
        $res = parent::uninstall($repo, $package);
        file_put_contents('installer-ops.log', 'uninstall:' . $package->getPrettyName() . "\n", FILE_APPEND);
        return $res;
    }
}
""",
            "pkg/src/InstallerPlugin.php": r"""<?php
namespace FixtureInstaller;
use Composer\Composer;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;

class InstallerPlugin implements PluginInterface
{
    public function activate(Composer $composer, IOInterface $io): void
    {
        $composer->getInstallationManager()->addInstaller(new CustomInstaller($io, $composer));
    }
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}
}
""",
        },
    )

    module_zip = base / "my-module.zip"
    make_zip(
        module_zip,
        {
            "pkg/src/Widget.php": "<?php\nnamespace CustomMod;\nclass Widget { public static function hi(): string { return 'custom-path-ok'; } }\n",
            "pkg/bin/mod-cli": "#!/usr/bin/env php\n<?php echo \"mod-cli-ok\\n\";\n",
        },
    )

    # Also test legacy composer-installer type!
    legacy_zip = base / "legacy-installer.zip"
    make_zip(
        legacy_zip,
        {
            "pkg/src/LegacyInstaller.php": r"""<?php
namespace FixtureLegacy;
use Composer\Installer\LibraryInstaller;
use Composer\Package\PackageInterface;

class LegacyInstaller extends LibraryInstaller
{
    public function supports(string $packageType): bool
    {
        return $packageType === 'legacy-widget';
    }

    public function getInstallPath(PackageInterface $package): string
    {
        $parts = explode('/', $package->getPrettyName());
        return 'legacy-widgets/' . end($parts);
    }
}
""",
        },
    )
    widget_zip = base / "legacy-widget.zip"
    make_zip(widget_zip, {"pkg/marker.txt": "legacy-ok"})

    manifest = {
        "name": "fixture/custom-app",
        "require": {
            "fixture/installer-plugin": "1.0.0",
            "fixture/my-mod": "1.0.0",
            "fixture/legacy-installer": "1.0.0",
            "fixture/old-widget": "1.0.0",
        },
        "config": {
            "allow-plugins": {
                "fixture/installer-plugin": True,
                "fixture/legacy-installer": True,
            }
        },
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": [
                    {
                        "name": "fixture/installer-plugin",
                        "version": "1.0.0",
                        "type": "composer-plugin",
                        "require": {"composer-plugin-api": "^2.0"},
                        "autoload": {"psr-4": {"FixtureInstaller\\": "src/"}},
                        "extra": {
                            "class": "FixtureInstaller\\InstallerPlugin",
                            "plugin-modifies-install-path": True,
                        },
                        "dist": {"type": "zip", "url": installer_zip.as_uri()},
                    },
                    {
                        "name": "fixture/my-mod",
                        "version": "1.0.0",
                        "type": "custom-module",
                        "autoload": {"psr-4": {"CustomMod\\": "src/"}},
                        "bin": ["bin/mod-cli"],
                        "dist": {"type": "zip", "url": module_zip.as_uri()},
                    },
                    {
                        "name": "fixture/legacy-installer",
                        "version": "1.0.0",
                        "type": "composer-installer",
                        "require": {"composer-plugin-api": "^2.0"},
                        "autoload": {"psr-4": {"FixtureLegacy\\": "src/"}},
                        "extra": {"class": "FixtureLegacy\\LegacyInstaller"},
                        "dist": {"type": "zip", "url": legacy_zip.as_uri()},
                    },
                    {
                        "name": "fixture/old-widget",
                        "version": "1.0.0",
                        "type": "legacy-widget",
                        "dist": {"type": "zip", "url": widget_zip.as_uri()},
                    },
                ],
            },
        ],
    }

    flags = ["--no-scripts", "--no-interaction", "--no-ansi"]
    for label, cmd in (("official", official), ("native", native)):
        proj = base / label
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        local_env = dict(env, COMPOSER_CACHE_DIR=str(proj / "cache"))
        run_cmd([*cmd, "update", "--no-audit", *flags], proj, local_env)

        # Installed outside vendor/
        assert (proj / "custom-modules/my-mod/src/Widget.php").is_file(), label
        assert not (proj / "vendor/fixture/my-mod").exists(), label
        assert (proj / "legacy-widgets/old-widget/marker.txt").read_text() == "legacy-ok", label
        assert "install:fixture/my-mod" in (proj / "installer-ops.log").read_text(), label

        # Autoload works from custom path
        out = run_cmd(
            [php_rs_bin, "-r", "require 'vendor/autoload.php'; echo CustomMod\\Widget::hi();"],
            proj,
            local_env,
        ).stdout
        assert out == "custom-path-ok", (label, out)

        # Bin proxy works for outside-vendor package
        out = run_cmd([*cmd, "exec", *flags, "mod-cli"], proj, local_env).stdout
        assert "mod-cli-ok" in out, (label, out)

        # Removing package cleans up outside-vendor directory
        run_cmd([*cmd, "remove", "--no-audit", *flags, "fixture/my-mod"], proj, local_env)
        assert not (proj / "custom-modules/my-mod").exists(), label
        assert "uninstall:fixture/my-mod" in (proj / "installer-ops.log").read_text(), label

    print("4. Custom installers (modern plugin + legacy composer-installer, outside-vendor paths, autoload, bin, remove) matched")


def verify_plugin_apis_and_commands(root, official, native, env):
    base = root / "plugin-apis"
    base.mkdir()

    # Local HTTP endpoint to test HttpDownloader::get()
    class ApiHandler(BaseHTTPRequestHandler):
        def do_GET(self):
            body = b'{"hello":"http-downloader"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), ApiHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        plugin_zip = base / "api-plugin.zip"
        make_zip(
            plugin_zip,
            {
                "pkg/src/GreetCommand.php": r"""<?php
namespace FixtureApi;
use Composer\Command\BaseCommand;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Input\InputOption;
use Symfony\Component\Console\Output\OutputInterface;

class GreetCommand extends BaseCommand
{
    protected function configure(): void
    {
        $this->setName('fixture:greet')
            ->setDescription('Greeting command from plugin')
            ->addOption('who', null, InputOption::VALUE_REQUIRED, 'Who to greet', 'World');
    }

    protected function execute(InputInterface $input, OutputInterface $output): int
    {
        $output->writeln('Hello ' . $input->getOption('who'));
        return 0;
    }
}
""",
                "pkg/src/Provider.php": r"""<?php
namespace FixtureApi;
use Composer\Plugin\Capability\CommandProvider;

class Provider implements CommandProvider
{
    public function getCommands(): array
    {
        return [new GreetCommand()];
    }
}
""",
                "pkg/src/Plugin.php": f"""<?php
namespace FixtureApi;
use Composer\\Composer;
use Composer\\EventDispatcher\\EventSubscriberInterface;
use Composer\\IO\\IOInterface;
use Composer\\Plugin\\Capable;
use Composer\\Plugin\\PluginEvents;
use Composer\\Plugin\\PluginInterface;
use Composer\\Semver\\Constraint\\Constraint;
use Composer\\Semver\\Semver;
use Composer\\Util\\Filesystem;

class Plugin implements PluginInterface, Capable, EventSubscriberInterface
{{
    public function activate(Composer $composer, IOInterface $io): void {{}}
    public function deactivate(Composer $composer, IOInterface $io): void {{}}
    public function uninstall(Composer $composer, IOInterface $io): void {{}}

    public function getCapabilities(): array
    {{
        return [
            \\Composer\\Plugin\\Capability\\CommandProvider::class => Provider::class,
        ];
    }}

    public static function getSubscribedEvents(): array
    {{
        return [PluginEvents::INIT => 'onInit'];
    }}

    public function onInit(): void
    {{
        file_put_contents('init-fired.txt', 'yes');
    }}

    public static function probe(\\Composer\\Script\\Event $event): void
    {{
        $composer = $event->getComposer();
        $c1 = new Constraint('>=', '1.0.0.0');
        $c2 = new Constraint('==', '1.5.0.0');
        $matches = $c1->matches($c2);
        $sat = Semver::satisfies('1.2.3', '^1.0');
        $fs = new Filesystem();
        $norm = $fs->normalizePath('a/b/../c');
        $resp = $composer->getLoop()->getHttpDownloader()->get('http://127.0.0.1:{port}/probe');
        $json = $resp->decodeJson();
        $phpFinder = new \\Symfony\\Component\\Process\\PhpExecutableFinder();
        $phpBin = $phpFinder->find(false);
        $proc = new \\Symfony\\Component\\Process\\Process([$phpBin, '-r', 'echo \"proc-ok\";']);
        $proc->mustRun();
        $sfFs = new \\Symfony\\Component\\Filesystem\\Filesystem();
        $sfPath = \\Symfony\\Component\\Filesystem\\Path::canonicalize('foo/bar/../baz');
        $finder = \\Symfony\\Component\\Finder\\Finder::create()->files()->in(getcwd())->depth('== 0')->name('composer.json');
        $pe = new \\Composer\\Util\\ProcessExecutor();
        $peOut = '';
        $peCode = $pe->execute(\\Composer\\Util\\ProcessExecutor::escape($phpBin) . ' -r ' . \\Composer\\Util\\ProcessExecutor::escape('echo "pe-ok";'), $peOut);
        $jf = new \\Composer\\Json\\JsonFile('composer.json');
        echo json_encode([
            'matches' => $matches,
            'sat' => $sat,
            'norm' => $norm,
            'http' => $json['hello'] ?? null,
            'local_count' => count($composer->getRepositoryManager()->getLocalRepository()->getPackages()),
            'php_found' => is_string($phpBin) && $phpBin !== '',
            'proc_out' => trim($proc->getOutput()),
            'sf_fs' => $sfFs->exists('composer.json'),
            'sf_path' => $sfPath,
            'finder_count' => $finder->count(),
            'pe_ok' => $peCode === 0 && trim($peOut) === 'pe-ok',
            'json_name' => $jf->read()['name'] ?? null,
            'preg_ok' => \\Composer\\Pcre\\Preg::isMatch('/^fixture\\//', $jf->read()['name'] ?? ''),
        ]), "\\n";
    }}
}}
""",
                "pkg/src/ScriptCmd.php": r"""<?php
namespace FixtureApi;
use Symfony\Component\Console\Command\Command;
use Symfony\Component\Console\Input\InputArgument;
use Symfony\Component\Console\Input\InputInterface;
use Symfony\Component\Console\Output\OutputInterface;

class ScriptCmd extends Command
{
    protected function configure(): void
    {
        $this->addArgument('item', InputArgument::OPTIONAL, 'Item', 'default-item');
    }

    protected function execute(InputInterface $input, OutputInterface $output): int
    {
        $output->writeln('script-cmd:' . $input->getArgument('item'));
        return 0;
    }
}
""",
            },
        )
        manifest = {
            "name": "fixture/api-app",
            "require": {"fixture/api-plugin": "1.0.0"},
            "config": {
                "allow-plugins": {"fixture/api-plugin": True},
                "secure-http": False,
            },
            "scripts": {
                "probe-apis": "FixtureApi\\Plugin::probe",
                "sym-script": "FixtureApi\\ScriptCmd",
            },
            "repositories": [
                {"packagist.org": False},
                {
                    "type": "package",
                    "package": {
                        "name": "fixture/api-plugin",
                        "version": "1.0.0",
                        "type": "composer-plugin",
                        "require": {"composer-plugin-api": "^2.0"},
                        "autoload": {"psr-4": {"FixtureApi\\": "src/"}},
                        "extra": {"class": "FixtureApi\\Plugin"},
                        "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                    },
                },
            ],
        }
        net_env = {k: v for k, v in env.items() if k != "COMPOSER_DISABLE_NETWORK"}
        for label, cmd in (("official", official), ("native", native)):
            proj = base / label
            proj.mkdir()
            (proj / "composer.json").write_text(json.dumps(manifest))
            local_env = dict(net_env, COMPOSER_CACHE_DIR=str(proj / "cache"))
            run_cmd([*cmd, "update", "--no-audit", "--no-scripts", "--no-interaction", "--no-ansi"], proj, local_env)

            # Semver, Constraint, Filesystem, HttpDownloader, RepositoryManager APIs (and PluginEvents::INIT fires on startup)
            out = run_cmd([*cmd, "run-script", "--no-interaction", "--no-ansi", "probe-apis"], proj, local_env).stdout.strip()
            assert (proj / "init-fired.txt").read_text() == "yes", label
            data = json.loads(out.splitlines()[-1])
            assert data == {
                "matches": True,
                "sat": True,
                "norm": "a/c",
                "http": "http-downloader",
                "local_count": 1,
                "php_found": True,
                "proc_out": "proc-ok",
                "sf_fs": True,
                "sf_path": "foo/baz",
                "finder_count": 1,
                "pe_ok": True,
                "json_name": "fixture/api-app",
                "preg_ok": True,
            }, (label, data)

            # Plugin CommandProvider command listed & executable (full name + abbreviated)
            listed = run_cmd([*cmd, "list", "--raw", "--no-ansi"], proj, local_env).stdout
            assert "fixture:greet" in listed, (label, listed)
            greet = run_cmd([*cmd, "fixture:greet", "--who=Antigravity", "--no-ansi"], proj, local_env).stdout
            assert "Hello Antigravity" in greet, (label, greet)
            abbr = run_cmd([*cmd, "f:g", "--who=Short", "--no-ansi"], proj, local_env).stdout
            assert "Hello Short" in abbr, (label, abbr)

            # Symfony Command class bound as a project script
            sym = run_cmd([*cmd, "sym-script", "alpha", "--no-ansi"], proj, local_env).stdout
            assert "script-cmd:alpha" in sym, (label, sym)
    finally:
        server.shutdown()
    print("5. Plugin APIs (Semver, HttpDownloader, Filesystem, RepoMgr, INIT), CommandProvider & Symfony Command scripts matched")


def verify_recursive_hook_no_deadlock(root, official, native, env):
    base = root / "recursive-hook"
    base.mkdir()
    pkg_zip = base / "leaf.zip"
    make_zip(pkg_zip, {"pkg/a.php": "<?php\n"})
    manifest = {
        "name": "fixture/recursive",
        "require": {"fixture/leaf": "1.0.0"},
        "scripts": {
            "post-package-install": ["@composer dump-autoload --no-scripts --no-plugins --no-interaction"],
        },
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": {
                    "name": "fixture/leaf",
                    "version": "1.0.0",
                    "dist": {"type": "zip", "url": pkg_zip.as_uri()},
                },
            },
        ],
    }
    for label, cmd in (("official", official), ("native", native)):
        proj = base / label
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        run_cmd(
            [*cmd, "update", "--no-audit", "--no-plugins", "--no-interaction", "--no-ansi"],
            proj,
            dict(env, COMPOSER_CACHE_DIR=str(proj / "cache")),
            timeout=15,
        )
        assert (proj / "vendor/fixture/leaf/a.php").is_file(), label
    print("6. Recursive @composer invocation inside post-package-install completed without vendor lock deadlock")


def verify_aliases_pins_and_solver_diagnostics(root, official, native, env):
    base = root / "aliases-and-solver"
    base.mkdir()
    flags = ["--no-plugins", "--no-scripts", "--no-interaction", "--no-ansi"]

    # Inline alias + branch-alias + #reference pin
    manifest = {
        "name": "fixture/alias-app",
        "require": {
            "fixture/aliased": "dev-main#abc1234567890 as 1.0.0",
            "fixture/consumer": "1.0.0",
            "fixture/branched": "^2.0@dev",
        },
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": [
                    {
                        "name": "fixture/aliased",
                        "version": "dev-main",
                        "type": "metapackage",
                        "dist": {"type": "zip", "url": "https://example.invalid/a.zip", "reference": "abc1234567890"},
                    },
                    {
                        "name": "fixture/consumer",
                        "version": "1.0.0",
                        "type": "metapackage",
                        "require": {"fixture/aliased": "^1.0"},
                    },
                    {
                        "name": "fixture/branched",
                        "version": "dev-main",
                        "type": "metapackage",
                        "extra": {"branch-alias": {"dev-main": "2.0.x-dev"}},
                    },
                ],
            },
        ],
    }
    locks = {}
    for label, cmd in (("official", official), ("native", native)):
        proj = base / f"alias-{label}"
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        run_cmd([*cmd, "update", "--no-install", "--no-audit", *flags], proj, env)
        locks[label] = json.loads((proj / "composer.lock").read_text())
        # Verify install from lock succeeds
        run_cmd([*cmd, "install", *flags], proj, env)

    assert locks["native"]["aliases"] == locks["official"]["aliases"], (
        locks["native"]["aliases"],
        locks["official"]["aliases"],
    )
    assert len(locks["native"]["aliases"]) == 1
    assert locks["native"]["aliases"][0]["package"] == "fixture/aliased"
    assert locks["native"]["aliases"][0]["alias"] == "1.0.0"

    # Solver diagnostics: missing package, stability mismatch, version mismatch, platform mismatch
    cases = [
        ("missing", {"fixture/nonexistent": "^1.0"}, [], "could not be found"),
        (
            "stability",
            {"fixture/alpha-only": "^1.0"},
            [{"name": "fixture/alpha-only", "version": "1.0.0-alpha1", "type": "metapackage"}],
            "minimum-stability",
        ),
        (
            "version",
            {"fixture/only-v1": "^2.0"},
            [{"name": "fixture/only-v1", "version": "1.0.0", "type": "metapackage"}],
            "does not match",
        ),
        ("platform", {"php": ">=99.0"}, [], "Problem 1"),
    ]
    for name, req, pkgs, expected_phrase in cases:
        proj = base / f"diag-{name}"
        proj.mkdir()
        (proj / "composer.json").write_text(
            json.dumps(
                {
                    "name": "fixture/diag",
                    "require": req,
                    "repositories": [{"packagist.org": False}, {"type": "package", "package": pkgs}],
                }
            )
        )
        res = run_cmd([*native, "update", "--no-install", "--no-audit", *flags], proj, env, expected=2)
        combined = res.stdout + res.stderr
        assert "Problem 1" in combined and expected_phrase in combined, (name, combined)

    print("7. Inline aliases, extra.branch-alias, #reference pins & Problem 1 solver diagnostics matched")


def verify_cli_commands_and_completion(root, official, native, env):
    base = root / "cli"
    base.mkdir()
    proj = base / "proj"
    proj.mkdir()
    (proj / "composer.json").write_text(
        json.dumps(
            {
                "name": "fixture/cli-app",
                "homepage": "https://example.org/home",
                "support": {"source": "https://github.com/fixture/cli-app"},
                "scripts": {"custom-task": "echo hi"},
                "require": {"fixture/dep": "1.0.0"},
                "repositories": [
                    {"packagist.org": False},
                    {
                        "type": "package",
                        "package": {
                            "name": "fixture/dep",
                            "version": "1.0.0",
                            "type": "metapackage",
                            "homepage": "https://example.org/dep",
                            "support": {"source": "https://github.com/fixture/dep"},
                        },
                    },
                ],
            }
        )
    )
    run_cmd([*native, "update", "--no-audit", "--no-plugins", "--no-scripts", "--no-interaction", "--no-ansi"], proj, env)

    # about
    about_out = run_cmd([*native, "about", "--no-ansi"], proj, env).stdout
    assert "Dependency Manager for PHP" in about_out

    # list --raw parity: every official command name exists in native list --raw!
    off_cmds = {line.split()[0] for line in run_cmd([*official, "list", "--raw", "--no-ansi"], proj, env).stdout.splitlines() if line.strip()}
    nat_cmds = {line.split()[0] for line in run_cmd([*native, "list", "--raw", "--no-ansi"], proj, env).stdout.splitlines() if line.strip()}
    missing = off_cmds - nat_cmds
    assert not missing, f"Native list --raw missing commands: {missing}"

    # list --format=json
    list_json = json.loads(run_cmd([*native, "list", "--format=json", "--no-ansi"], proj, env).stdout)
    assert any(c["name"] == "install" for c in list_json["commands"])

    # help
    help_out = run_cmd([*native, "help", "install", "--no-ansi"], proj, env).stdout
    assert "Usage:" in help_out

    # browse / home with --show and --homepage
    for sub in ("browse", "home"):
        out = run_cmd([*native, sub, "--show"], proj, env).stdout.strip()
        assert out == "https://github.com/fixture/cli-app", out
        out_hp = run_cmd([*native, sub, "--homepage", "--show"], proj, env).stdout.strip()
        assert out_hp == "https://example.org/home", out_hp
        out_dep = run_cmd([*native, sub, "--show", "fixture/dep"], proj, env).stdout.strip()
        assert out_dep == "https://github.com/fixture/dep", out_dep

    # self-update
    su = run_cmd([*native, "self-update"], proj, env).stdout
    assert "native" in su.lower() or "php-rs" in su.lower(), su

    # completion & _complete
    for shell in ("bash", "zsh", "fish"):
        comp = run_cmd([*native, "completion", shell], proj, env).stdout
        assert "_complete" in comp, (shell, comp)
    c_cmds = run_cmd([*native, "_complete", "-sbash", "-c1", "-icomposer", "-iinst"], proj, env).stdout.splitlines()
    assert "install" in c_cmds, c_cmds
    c_pkgs = run_cmd([*native, "_complete", "-sbash", "-c2", "-icomposer", "-ishow", "-ifix"], proj, env).stdout.splitlines()
    assert "fixture/dep" in c_pkgs, c_pkgs

    # Unambiguous prefix abbreviation + ambiguous prefix error
    abbr_out = run_cmd([*native, "abo", "--no-ansi"], proj, env).stdout
    assert "Dependency Manager for PHP" in abbr_out
    ambig = run_cmd([*native, "in", "--no-ansi"], proj, env, expected=1)
    assert "ambiguous" in (ambig.stdout + ambig.stderr).lower(), ambig.stderr

    # config.use-parent-dir: true
    home_parent = base / "home-parent"
    home_parent.mkdir()
    (home_parent / "config.json").write_text(json.dumps({"config": {"use-parent-dir": True}}))
    sub = proj / "nested/dir"
    sub.mkdir(parents=True)
    parent_env = dict(env, COMPOSER_HOME=str(home_parent))
    show_out = run_cmd([*native, "show", "--no-ansi"], sub, parent_env).stdout
    assert "fixture/dep" in show_out, show_out

    print("8. CLI commands (list/help/about/browse/home/self-update/completion/_complete), abbreviations & use-parent-dir matched")


def verify_interactive_plugin_auth(root, official, native, env):
    base = root / "interactive-auth"
    base.mkdir()
    plugin_zip = base / "auth-plugin.zip"
    make_zip(
        plugin_zip,
        {
            "pkg/src/Plugin.php": r"""<?php
namespace FixtureAuth;
use Composer\Composer;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;
class Plugin implements PluginInterface {
    public function activate(Composer $composer, IOInterface $io): void {
        file_put_contents('auth-activated.txt', 'yes');
    }
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}
}
"""
        },
    )
    manifest = {
        "name": "fixture/auth-app",
        "require": {"fixture/auth-plugin": "1.0.0"},
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": {
                    "name": "fixture/auth-plugin",
                    "version": "1.0.0",
                    "type": "composer-plugin",
                    "require": {"composer-plugin-api": "^2.0"},
                    "autoload": {"psr-4": {"FixtureAuth\\": "src/"}},
                    "extra": {"class": "FixtureAuth\\Plugin"},
                    "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                },
            },
        ],
    }

    # Test interactive 'y' -> persists allow-plugins=true and activates
    proj_y = base / "answer-y"
    proj_y.mkdir()
    (proj_y / "composer.json").write_text(json.dumps(manifest))
    inter_env = dict(env, COMPOSER_TESTS_ARE_RUNNING="1", COMPOSER_CACHE_DIR=str(proj_y / "cache"))
    run_cmd([*native, "update", "--no-audit", "--no-scripts", "--no-ansi"], proj_y, inter_env, input_text="y\n")
    assert (proj_y / "auth-activated.txt").exists()
    updated = json.loads((proj_y / "composer.json").read_text())
    assert updated["config"]["allow-plugins"]["fixture/auth-plugin"] is True

    # Test interactive 'n' -> persists allow-plugins=false and does not activate
    proj_n = base / "answer-n"
    proj_n.mkdir()
    (proj_n / "composer.json").write_text(json.dumps(manifest))
    run_cmd([*native, "update", "--no-audit", "--no-scripts", "--no-ansi"], proj_n, inter_env, input_text="n\n")
    assert not (proj_n / "auth-activated.txt").exists()
    updated_n = json.loads((proj_n / "composer.json").read_text())
    assert updated_n["config"]["allow-plugins"]["fixture/auth-plugin"] is False

    # Test interactive 'd' -> does NOT persist and does not activate
    proj_d = base / "answer-d"
    proj_d.mkdir()
    (proj_d / "composer.json").write_text(json.dumps(manifest))
    run_cmd([*native, "update", "--no-audit", "--no-scripts", "--no-ansi"], proj_d, inter_env, input_text="d\n")
    assert not (proj_d / "auth-activated.txt").exists()
    updated_d = json.loads((proj_d / "composer.json").read_text())
    assert "config" not in updated_d

    print("9. Interactive plugin authorization (y/n/d persistence & activation) matched")


def verify_diagnose_and_cache_gc(root, official, native, env):
    base = root / "diagnose-gc"
    base.mkdir()
    plugin_zip = base / "diag-plugin.zip"
    make_zip(
        plugin_zip,
        {
            "pkg/src/Plugin.php": r"""<?php
namespace FixtureDiag;
use Composer\Composer;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;
class Plugin implements PluginInterface {
    public function activate(Composer $composer, IOInterface $io): void {}
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}
}
"""
        },
    )
    proj = base / "proj"
    proj.mkdir()
    (proj / "composer.json").write_text(
        json.dumps(
            {
                "name": "fixture/diag-app",
                "description": "Diagnose test app",
                "license": "MIT",
                "require": {"fixture/diag-plugin": "^1.0"},
                "config": {"allow-plugins": {"fixture/diag-plugin": True}},
                "repositories": [
                    {"packagist.org": False},
                    {
                        "type": "package",
                        "package": {
                            "name": "fixture/diag-plugin",
                            "version": "1.0.0",
                            "type": "composer-plugin",
                            "require": {"composer-plugin-api": "^2.0"},
                            "autoload": {"psr-4": {"FixtureDiag\\": "src/"}},
                            "extra": {"class": "FixtureDiag\\Plugin"},
                            "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                        },
                    },
                ],
            }
        )
    )
    cache_dir = proj / "cache"
    local_env = dict(
        env,
        COMPOSER_CACHE_DIR=str(cache_dir),
        COMPOSER_AUTH=json.dumps({"github-oauth": {"github.com": "ghp_dummy_token"}}),
        HTTP_PROXY="http://127.0.0.1:8080",
    )
    run_cmd([*native, "update", "--no-audit", "--no-scripts", "--no-interaction", "--no-ansi"], proj, local_env)

    diag = run_cmd([*native, "diagnose", "--no-ansi"], proj, local_env).stdout
    assert "OpenSSL version:" in diag, diag
    assert "Active plugins: fixture/diag-plugin" in diag, diag
    assert "Checking http_proxy: OK" in diag, diag
    assert "Checking github.com oauth access:" in diag, diag
    assert "Checking composer version: OK" in diag, diag

    diag_no_plug = run_cmd([*native, "diagnose", "--no-plugins", "--no-ansi"], proj, local_env).stdout
    assert "Active plugins: \n" in diag_no_plug, diag_no_plug

    # Cache GC on expired non-ZIP and ZIP files
    files_cache = cache_dir / "files/dist/old"
    files_cache.mkdir(parents=True, exist_ok=True)
    stale_tar = files_cache / "deadbeef.tar"
    stale_tar.write_bytes(b"old-tar-bytes")
    ancient = time.time() - 86400 * 400
    os.utime(stale_tar, (ancient, ancient))
    run_cmd([*native, "clear-cache", "--gc", "--no-ansi"], proj, local_env)
    assert not stale_tar.exists(), "clear-cache --gc should evict expired non-ZIP cache entry"

    print("10. Diagnose (active plugins, OpenSSL, proxy, GitHub OAuth) & non-ZIP cache GC matched")


def verify_real_world_framework_regressions(root, official, native, php_rs_bin, env):
    base = root / "framework-regressions"
    base.mkdir()

    # 1. Parenthesized break(2)/continue(2) (required by phpcs in CakePHP)
    out = run_cmd(
        [php_rs_bin, "-r", "while (true) { switch ('s') { case 's': break(2); } } echo 'break2-ok';"],
        base,
        env,
    ).stdout
    assert out == "break2-ok", out

    # 2. Complex constraints from Mezzio/CakePHP: ^3.0.0rc5, dev-2.0.X@dev, 3.next-dev as 3.5.0
    #    plus Composer\Util\Filesystem::findShortestPath, Bound/Intervals, RootPackage::setStabilityFlags,
    #    EventDispatcher::dispatchScript, RepositoryManager::findPackage, Cache, JsonManipulator
    plugin_zip = base / "fw-reg-plugin.zip"
    make_zip(
        plugin_zip,
        {
            "pkg/src/Plugin.php": r"""<?php
namespace FwReg;
use Composer\Cache;
use Composer\Composer;
use Composer\EventDispatcher\EventSubscriberInterface;
use Composer\IO\IOInterface;
use Composer\Json\JsonManipulator;
use Composer\Plugin\PluginInterface;
use Composer\Repository\InstalledRepository;
use Composer\Repository\RepositoryFactory;
use Composer\Repository\RootPackageRepository;
use Composer\Script\Event;
use Composer\Script\ScriptEvents;
use Composer\Semver\Intervals;
use Composer\Semver\VersionParser;
use Composer\Util\Filesystem;

class Plugin implements PluginInterface, EventSubscriberInterface
{
    public function activate(Composer $composer, IOInterface $io): void {}
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}

    public static function getSubscribedEvents(): array
    {
        return [
            ScriptEvents::POST_INSTALL_CMD => 'onPost',
            ScriptEvents::POST_UPDATE_CMD => 'onPost',
            'custom-sub-event' => 'onCustom',
        ];
    }

    public function onCustom(): void
    {
        file_put_contents('sub-event.txt', 'dispatched');
    }

    public function onPost(Event $event): void
    {
        $composer = $event->getComposer();
        $fs = new Filesystem();
        $rel = $fs->findShortestPath('/a/b/c/d', '/a/b/x/y', true);
        $vp = new VersionParser();
        $c = $vp->parseConstraints('^2.0');
        $low = $c->getLowerBound();
        $high = $c->getUpperBound();
        $compacted = Intervals::compactConstraint($c);
        $composer->getPackage()->setStabilityFlags(['foo/bar' => 20]);
        $found = $composer->getRepositoryManager()->findPackage('fw/reg-plugin', '*');
        $composer->getEventDispatcher()->dispatchScript('custom-sub-event');
        $cache = new Cache($event->getIO(), getcwd() . '/tmp-cache');
        $cache->write('k', 'v');
        $manip = new JsonManipulator('{"name":"x/y"}');
        $manip->addMainKey('license', 'MIT');
        $rootRepo = $composer->getPackage()->getRepository() ?? new RootPackageRepository(clone $composer->getPackage());
        $instRepo = new InstalledRepository([$rootRepo, $composer->getRepositoryManager()->getLocalRepository()]);
        $providers = $instRepo->findPackagesWithReplacersAndProviders('fw/reg-plugin');
        $hasDefaultReposFactory = method_exists(RepositoryFactory::class, 'defaultReposWithDefaultManager');
        file_put_contents('fw-reg.json', json_encode([
            'rel' => $rel,
            'low_zero' => $low->isZero(),
            'low_ver' => $low->getVersion(),
            'high_inf' => $high->isPositiveInfinity(),
            'high_ver' => $high->getVersion(),
            'compact_ok' => $compacted->getLowerBound()->getVersion() === $low->getVersion(),
            'found' => $found !== null ? $found->getName() : null,
            'cache' => $cache->read('k'),
            'manip_mit' => json_decode($manip->getContents(), true)['license'] ?? null,
            'inst_providers' => array_map(static fn ($p) => $p->getName(), $providers),
            'has_repo_factory' => $hasDefaultReposFactory,
        ]));
    }
}
"""
        },
    )

    manifest = {
        "name": "fixture/fw-reg",
        "require": {
            "fw/reg-plugin": "^1.0.0rc1 || dev-2.0.X@dev",
            "fw/branch-edge": "dev-3.next as 3.5.0",
        },
        "config": {"allow-plugins": {"fw/reg-plugin": True}},
        "repositories": [
            {"packagist.org": False},
            {
                "type": "package",
                "package": [
                    {
                        "name": "fw/reg-plugin",
                        "version": "1.0.0",
                        "type": "composer-plugin",
                        "require": {"composer-plugin-api": "^2.0"},
                        "autoload": {"psr-4": {"FwReg\\": "src/"}},
                        "extra": {"class": "FwReg\\Plugin"},
                        "dist": {"type": "zip", "url": plugin_zip.as_uri()},
                    },
                    {
                        "name": "fw/branch-edge",
                        "version": "dev-3.next",
                        "type": "metapackage",
                    },
                    {
                        "name": "fw/legacy-pkg",
                        "version": "1.0.0",
                        "type": "metapackage",
                        "require": {"fw/branch-edge": "3.next-dev as 3.5.0"},
                    },
                ],
            },
        ],
    }

    flags = ["--no-scripts", "--no-interaction", "--no-ansi"]
    for label, cmd in (("official", official), ("native", native)):
        proj = base / label
        proj.mkdir()
        (proj / "composer.json").write_text(json.dumps(manifest))
        run_cmd([*cmd, "update", "--no-audit", *flags], proj, dict(env, COMPOSER_CACHE_DIR=str(proj / "cache")))
        res = json.loads((proj / "fw-reg.json").read_text())
        assert res == {
            "rel": "../../x/y",
            "low_zero": False,
            "low_ver": "2.0.0.0-dev",
            "high_inf": False,
            "high_ver": "3.0.0.0-dev",
            "compact_ok": True,
            "found": "fw/reg-plugin",
            "cache": "v",
            "manip_mit": "MIT",
            "inst_providers": ["fw/reg-plugin"],
            "has_repo_factory": True,
        }, (label, res)
        assert (proj / "sub-event.txt").read_text() == "dispatched", label

    # 3. Object-keyed unminified Composer v2 metadata (wp-packages.org / WPackagist)
    class V2ObjHandler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/packages.json":
                body = json.dumps({"metadata-url": "/p2/%package%.json"}).encode()
            elif self.path == "/p2/wp-theme/sample.json":
                body = json.dumps(
                    {
                        "packages": {
                            "wp-theme/sample": {
                                "1.0": {
                                    "name": "wp-theme/sample",
                                    "version": "1.0",
                                    "type": "metapackage",
                                }
                            }
                        }
                    }
                ).encode()
            else:
                self.send_response(404)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    srv = ThreadingHTTPServer(("127.0.0.1", 0), V2ObjHandler)
    port = srv.server_address[1]
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    try:
        net_env = {k: v for k, v in env.items() if k != "COMPOSER_DISABLE_NETWORK"}
        v2_manifest = {
            "name": "fixture/v2-obj",
            "require": {"wp-theme/sample": "^1.0"},
            "config": {"secure-http": False},
            "repositories": [
                {"packagist.org": False},
                {"type": "composer", "url": f"http://127.0.0.1:{port}"},
            ],
        }
        for label, cmd in (("official", official), ("native", native)):
            proj = base / f"v2-{label}"
            proj.mkdir()
            (proj / "composer.json").write_text(json.dumps(v2_manifest))
            run_cmd(
                [*cmd, "update", "--no-audit", "--no-plugins", *flags],
                proj,
                dict(net_env, COMPOSER_CACHE_DIR=str(proj / "cache")),
            )
            lock = json.loads((proj / "composer.lock").read_text())
            assert [p["name"] for p in lock["packages"]] == ["wp-theme/sample"], (label, lock)
    finally:
        srv.shutdown()

    print("11. Real-world framework regressions (break(2), rc/dev-X/branch constraints, Filesystem/Bound/Cache/JsonManipulator, v2 obj) matched")


def verify_indicatif_progress_bar(root, native, env):
    import fcntl
    import pty
    import re
    import select
    import struct
    import termios

    base = root / "indicatif-progress"
    base.mkdir()

    def make_zip_bytes(pkg_name, size_kb=64):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as zf:
            zf.writestr(f"{pkg_name}/composer.json", json.dumps({"name": pkg_name, "version": "1.0.0"}))
            zf.writestr(f"{pkg_name}/src/Blob.php", "<?php\n// " + ("A" * (size_kb * 1024)))
        return buf.getvalue()

    zips = {f"prog/pkg-{i}": make_zip_bytes(f"prog/pkg-{i}", 64) for i in range(4)}

    class ThrottledRepo(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/packages.json":
                body = json.dumps({"metadata-url": "/p2/%package%.json"}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path.startswith("/p2/") and self.path.endswith(".json"):
                pkg = self.path[4:-5]
                if pkg not in zips:
                    self.send_response(404)
                    self.end_headers()
                    return
                time.sleep(0.03)
                body = json.dumps(
                    {
                        "packages": {
                            pkg: [
                                {
                                    "name": pkg,
                                    "version": "1.0.0",
                                    "dist": {
                                        "type": "zip",
                                        "url": f"http://127.0.0.1:{self.server.server_address[1]}/dist/{pkg}.zip",
                                    },
                                }
                            ]
                        }
                    }
                ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path.startswith("/dist/") and self.path.endswith(".zip"):
                pkg = self.path[6:-4]
                data = zips[pkg]
                self.send_response(200)
                self.send_header("Content-Type", "application/zip")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                for off in range(0, len(data), 16384):
                    self.wfile.write(data[off : off + 16384])
                    self.wfile.flush()
                    time.sleep(0.03)
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, *args):
            pass

    def run_pty(cmd, cwd, extra_env=None, timeout=30):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
        run_env = {k: v for k, v in env.items() if k not in ("COMPOSER_DISABLE_NETWORK", "NO_COLOR", "COMPOSER_NO_PROGRESS", "PHP_RS_COMPOSER_PROGRESS")}
        run_env["TERM"] = "xterm-256color"
        if extra_env:
            run_env.update(extra_env)
        proc = subprocess.Popen(cmd, cwd=cwd, env=run_env, stdin=slave, stdout=slave, stderr=slave, close_fds=True)
        os.close(slave)
        chunks = []
        deadline = time.monotonic() + timeout
        try:
            while True:
                r, _, _ = select.select([master], [], [], 0.1)
                if r:
                    try:
                        data = os.read(master, 8192)
                        if not data:
                            break
                        chunks.append(data)
                    except OSError:
                        break
                elif proc.poll() is not None:
                    while True:
                        r2, _, _ = select.select([master], [], [], 0.05)
                        if not r2:
                            break
                        try:
                            data = os.read(master, 8192)
                            if not data:
                                break
                            chunks.append(data)
                        except OSError:
                            break
                    break
                if time.monotonic() > deadline:
                    proc.kill()
                    raise TimeoutError(f"PTY command timed out: {cmd}")
        finally:
            os.close(master)
        return proc.wait(), b"".join(chunks).decode("utf-8", "replace")

    ansi_re = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
    color_re = re.compile(r"\x1b\[[0-9;]*m")

    srv = ThreadingHTTPServer(("127.0.0.1", 0), ThrottledRepo)
    port = srv.server_address[1]
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    try:
        proj = base / "proj"
        proj.mkdir()
        (proj / "composer.json").write_text(
            json.dumps(
                {
                    "name": "fixture/progress-app",
                    "require": {f"prog/pkg-{i}": "^1.0" for i in range(4)},
                    "config": {"secure-http": False},
                    "repositories": [
                        {"packagist.org": False},
                        {"type": "composer", "url": f"http://127.0.0.1:{port}"},
                    ],
                }
            )
        )
        cache_env = {"COMPOSER_CACHE_DIR": str(proj / "cache")}

        # 1. Cold PTY update: metadata multi-lane, solver spinner, main bar + concurrent lanes, autoload spinner
        rc, out = run_pty([*native, "update", "--no-audit", "--no-interaction"], proj, cache_env)
        assert rc == 0, out
        plain = ansi_re.sub("", out)
        assert "Resolved metadata for 4 packages" in plain, plain
        assert "Resolved 4 dependencies" in plain, plain
        assert "Installing" in plain and "━" in plain and "↓" in plain, plain
        assert "├─" in plain and "└─" in plain, plain
        assert "⇣" in plain, plain
        assert "active" in plain, plain
        assert "Installed 4 packages" in plain and "downloaded" in plain, plain
        assert "Generated autoload files" in plain, plain
        assert "Extracting archive" not in plain, plain

        # 2. Warm cached PTY install (concurrent cache restore lanes)
        shutil.rmtree(proj / "vendor")
        rc, out = run_pty([*native, "install", "--no-interaction"], proj, cache_env)
        assert rc == 0, out
        plain_b = ansi_re.sub("", out)
        assert "Installed 4 packages (all cached)" in plain_b, plain_b
        assert "├─" in plain_b and "└─" in plain_b, plain_b

        # 3. PTY with --no-progress -> classic plain lines
        shutil.rmtree(proj / "vendor")
        rc, out = run_pty([*native, "install", "--no-progress", "--no-interaction"], proj, cache_env)
        assert rc == 0, out
        assert "━" not in out and "✓" not in out, out
        assert "Restoring cached archive" in out or "Extracting archive" in out, out

        # 4. PTY with --no-ansi -> zero ANSI escape codes
        shutil.rmtree(proj / "vendor")
        rc, out = run_pty([*native, "install", "--no-ansi", "--no-interaction"], proj, cache_env)
        assert rc == 0, out
        assert "\x1b[" not in out, repr(out)

        # 5. PTY with NO_COLOR=1 -> progress bars active, zero SGR color escapes
        shutil.rmtree(proj / "vendor")
        rc, out = run_pty([*native, "install", "--no-interaction"], proj, {**cache_env, "NO_COLOR": "1"})
        assert rc == 0, out
        assert not color_re.search(out), repr(out)
        assert "Installed 4 packages (all cached)" in ansi_re.sub("", out), out

        # 6. PTY with -v -> both progress bar summary and per-package lines
        shutil.rmtree(proj / "vendor")
        rc, out = run_pty([*native, "install", "-v", "--no-interaction"], proj, cache_env)
        assert rc == 0, out
        plain_v = ansi_re.sub("", out)
        assert "Installed 4 packages (all cached)" in plain_v, plain_v
        assert "prog/pkg-0" in plain_v, plain_v

        # 7. Non-TTY pipe -> zero progress bar / zero ANSI escapes
        shutil.rmtree(proj / "vendor")
        pipe_env = {k: v for k, v in env.items() if k != "COMPOSER_DISABLE_NETWORK"}
        pipe_env.update(cache_env)
        res = run_cmd([*native, "install", "--no-interaction"], proj, pipe_env)
        assert "\x1b[" not in res.stderr and "━" not in res.stderr and "✓" not in res.stderr, res.stderr
        assert "Restoring cached archive" in res.stderr or "Extracting archive" in res.stderr, res.stderr
    finally:
        srv.shutdown()

    print("12. Modern indicatif progress bars (PTY cold/cached/NO_COLOR/verbose, --no-progress, --no-ansi, pipe) verified")


if __name__ == "__main__":
    main()
