#!/usr/bin/env python3
"""Build the pinned PHP 8.5.14-dev CLI beside target/release, without installing it.

Uses an isolated git worktree and the installed Homebrew PHP's extension/library
configuration. Prerequisites: autoconf, bison >= 3, re2c, and the Homebrew PHP
development dependencies. Configure/build logs and metadata stay in the worktree.
"""
import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess

ROOT = Path(__file__).resolve().parent.parent
REVISION = "50207d1f5ad"
DESTINATION = ROOT / "target/php-reference-8.5.14-dev"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="local php-src git checkout")
    parser.add_argument("--php-config", default="/opt/homebrew/bin/php-config")
    parser.add_argument("-j", type=int, default=4)
    args = parser.parse_args()
    if args.j < 1:
        parser.error("-j must be positive")

    def git(*argv, cwd=args.source):
        return subprocess.check_output(["git", "-C", str(cwd), *argv], text=True).strip()

    revision = git("rev-parse", REVISION + "^{commit}")
    if DESTINATION.exists():
        if git("rev-parse", "HEAD", cwd=DESTINATION) != revision:
            raise SystemExit(f"Refusing to reuse a different revision at {DESTINATION}")
        if git("status", "--porcelain", "--untracked-files=no", cwd=DESTINATION):
            raise SystemExit(f"Refusing to build modified reference sources at {DESTINATION}")
    else:
        DESTINATION.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "-C", str(args.source), "worktree", "add",
                        "--detach", str(DESTINATION), revision], check=True)

    env = dict(os.environ)
    env["PATH"] = "/opt/homebrew/opt/bison/bin:/opt/homebrew/bin:" + env.get("PATH", "")

    def run(argv, log):
        path = DESTINATION / log
        print(shlex.join(argv[:2]), "->", path, flush=True)
        with path.open("wb") as output:
            result = subprocess.run(argv, cwd=DESTINATION, env=env,
                                    stdout=output, stderr=subprocess.STDOUT)
        if result.returncode:
            raise SystemExit(f"Command failed ({result.returncode}); see {path}")

    run(["./buildconf", "--force"], "reference-buildconf.log")
    original = subprocess.check_output([args.php_config, "--configure-options"], text=True)
    omit = {"--prefix", "--localstatedir", "--sysconfdir", "--with-config-file-path",
            "--with-config-file-scan-dir", "--with-pear", "--enable-fpm", "--enable-phpdbg",
            "--enable-phpdbg-readline", "--with-apxs2", "--with-fpm-user",
            "--with-fpm-group", "--enable-dtrace"}
    configure = []
    configured_env = {}
    for value in shlex.split(original):
        if not value.startswith("--") and "=" in value:
            key, value = value.split("=", 1)
            env[key] = configured_env[key] = value
        elif value.split("=", 1)[0] not in omit:
            configure.append(value)
    configure += ["--prefix=" + str(DESTINATION / "install"),
                  "--with-config-file-path=" + str(DESTINATION / "install/etc"),
                  "--with-config-file-scan-dir=" + str(DESTINATION / "install/etc/conf.d"),
                  "--disable-cgi", "--disable-phpdbg", "--without-pear"]
    env["PHP_BUILD_PROVIDER"] = configured_env["PHP_BUILD_PROVIDER"] = "php-rs reference"
    (DESTINATION / "reference-build.json").write_text(json.dumps({
        "revision": revision, "configure": configure, "environment": configured_env,
    }, indent=2) + "\n")
    run(["./configure", *configure], "reference-configure.log")

    # SDK libraries can shadow those selected by pkg-config: libldap/libtidy
    # lack detected APIs, while libcurl silently links but changes behavior.
    # Preserve the configured Homebrew search order ahead of every SDK path.
    makefile = (DESTINATION / "Makefile").read_text()
    flags = next(line.split("=", 1)[1].strip() for line in makefile.splitlines()
                 if line.startswith("EXTRA_LDFLAGS_PROGRAM ="))
    homebrew_paths = list(dict.fromkeys(
        flag for flag in shlex.split(flags) if flag.startswith("-L/opt/homebrew/")))
    flags = shlex.join(homebrew_paths) + " " + flags
    metadata_path = DESTINATION / "reference-build.json"
    metadata = json.loads(metadata_path.read_text())
    metadata["extra_ldflags_program"] = flags
    metadata_path.write_text(json.dumps(metadata, indent=2) + "\n")
    executable = DESTINATION / "sapi/cli/php"
    # Make does not treat changed command-line link flags as dependencies.
    # Remove only our generated CLI to ensure an existing worktree is relinked.
    executable.unlink(missing_ok=True)
    run(["make", f"-j{args.j}", "sapi/cli/php", "EXTRA_LDFLAGS_PROGRAM=" + flags],
        "reference-make.log")
    (DESTINATION / "reference-linkage.txt").write_bytes(
        subprocess.check_output(["otool", "-L", str(executable)]))
    subprocess.run([str(executable), "-n", "-v"], check=True)


if __name__ == "__main__":
    main()
