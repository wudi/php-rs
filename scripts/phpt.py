#!/usr/bin/env python3
"""Shared .phpt handling: section parsing, EXPECTF translation, INI/ENV
forwarding, SKIPIF/EXTENSIONS skipping, and the pass/fail/skip/stale verdict.

This is the single home for PHPT plumbing in this repo. Import it instead of
writing another section parser: agents have rewritten this four times, and the
copies disagreed on `%e`, the non-greedy `%a`, and what `--EXTENSIONS--` means.

Matching follows php-src/run-tests.php exactly (expectf_to_regex ~line 2856,
the comparison at ~line 2584, and TestFile::readFile for sections):

  * output and expectation are `trim()`ed, then CRLF are folded to LF
    (PHP's trim strips " \\t\\n\\r\\0\\x0b" only -- not form feed);
  * EXPECT is a byte-exact compare of the trimmed strings;
  * EXPECTF is `^<translated>$` with /s; EXPECTREGEX is used verbatim;
  * `%r...%r` sections are copied unquoted (and survive as-is inside the regex),
    but the `%x` replacement table is still applied to the whole result, so a
    placeholder inside `%r` is translated too;
  * an unbalanced `%r` is literal text, not a tag.

Verdicts: `pass` (matching output and exit status), `fail` (a difference
to investigate when the reference agrees with the test, or a timeout), `skip`
(unsupported section, reference lacks a required extension, reference SKIPIF
says skip), `stale` (they differ and the reference *also* disagrees with the
test's own expectation, so the test is wrong). `--XFAIL--` needs no special
case: an expected failure lands in `stale`.

CLI:
  phpt.py [-j N] [-t SECONDS] [-v] [-o failures.txt] PATH_OR_DIR...
  phpt.py --self-test

env:
  REF_PHP       reference interpreter (default target/php-reference-8.5.14-dev/sapi/cli/php)
  PHP_RS        interpreter under test (default target/release/php-rs)
  PHPT_TIMEOUT  default per-test timeout, overridden by -t

Per-test timeout defaults to 60 s: the same value run-tests.php uses
(TEST_TIMEOUT), and comfortably above the slowest test in the php-src suites
(iso8859_encodings.phpt, ~2.5 s). Override with -t or PHPT_TIMEOUT.

Scratch files: each test's --FILE-- is written to `<test dir>/<name>.php`, the
name run-tests.php uses, and removed afterwards. That name is not optional --
~28 php-src tests print their own basename, and ~65 expectations contain an
absolute `__DIR__` path -- so a temp directory or a unique suffix would change
the output under test. To stay safe when several agents run suites over the
same php-src checkout at once, each test holds an exclusive flock on its .phpt
for the whole write/run/cleanup window. The lock is per test, not per
directory, so tests in one directory still run in parallel. The one visible
side effect: while a test runs, its `<name>.php` briefly exists next to it, so
a test that lists its own directory can see that entry (run-tests.php has the
same behaviour with its `<name>.php`).
"""
import fcntl
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF = os.environ.get("REF_PHP", os.path.join(ROOT, "target/php-reference-8.5.14-dev/sapi/cli/php"))
DEFAULT_TIMEOUT = float(os.environ.get("PHPT_TIMEOUT", 60))
# `-p PHP_RS_PATH`: TEST_PHP_EXECUTABLE that support files see under php-rs
# (see env_for); None means "do not set it", the historical behaviour.
BIN_INTERPRETER = None

# Sections that need a SAPI or harness feature this repo does not emulate.
# EXTENSIONS is deliberately absent: it only means "skip when the reference
# lacks this extension". Treating it as unsupported silently skipped every
# mbstring and iconv test.
UNSUPPORTED = {"POST", "POST_RAW", "GET", "COOKIE", "CGI", "STDIN",
               "PUT", "GZIP_POST", "DEFLATE_POST", "FILE_EXTERNAL",
               "EXPECT_EXTERNAL", "EXPECTF_EXTERNAL", "EXPECTREGEX_EXTERNAL",
               "PHPDBG", "CAPTURE_STDIO", "REDIRECTTEST", "EXPECTHEADERS"}

# PHP trim()'s default character list; Python's str.strip() strips more.
_PHP_TRIM = b" \t\n\r\0\x0b"


def php_trim(s):
    """PHP trim(): strip " \\t\\n\\r\\0\\x0b" from both ends. Bytes in, bytes out."""
    return s.strip(_PHP_TRIM)


# preg_quote($s, '/') from ext/pcre/php_pcre.c: these bytes get a backslash,
# NUL becomes the four bytes \\000, and '/' (the delimiter) is escaped too.
_PREG_QUOTE = frozenset(b".\\+*?[^]$(){}=!<>|:-#/")
_SEP = os.sep.encode()


def preg_quote(s):
    """Byte-for-byte equivalent of preg_quote($s, '/')."""
    out = bytearray()
    for c in s:
        if c == 0:
            out += b"\\000"
        elif c in _PREG_QUOTE:
            out += b"\\" + bytes((c,))
        else:
            out.append(c)
    return bytes(out)


# run-tests.php:2890, %e is preg_quote(DIRECTORY_SEPARATOR, '/')
_FMT = {
    b"%e": preg_quote(_SEP),
    b"%s": rb"[^\r\n]+",
    b"%S": rb"[^\r\n]*",
    b"%a": rb".+?",
    b"%A": rb".*?",
    b"%w": rb"\s*",
    b"%i": rb"[+-]?\d+",
    b"%d": rb"\d+",
    b"%x": rb"[0-9a-fA-F]+",
    b"%f": rb"[+-]?(?:\d+|(?=\.\d))(?:\.\d+)?(?:[Ee][+-]?\d+)?",
    b"%c": rb".",
    b"%0": rb"\x00",
}


def expectf_to_regex(wanted):
    """Translate EXPECTF bytes to regex bytes, as expectf_to_regex() does."""
    wanted = wanted.replace(b"\r\n", b"\n")
    quoted = bytearray()
    i, n = 0, len(wanted)
    while i < n:
        start = wanted.find(b"%r", i)
        if start < 0:
            quoted += preg_quote(wanted[i:])
            break
        quoted += preg_quote(wanted[i:start])
        end = wanted.find(b"%r", start + 2)
        if end < 0:  # unbalanced tag: run-tests quotes the rest, %r included
            quoted += preg_quote(wanted[start:])
            break
        quoted += b"(" + wanted[start + 2:end] + b")"
        i = end + 2
    # strtr over the whole string, including the %r bodies (run-tests does the
    # same after quoting, so placeholders inside %r are still translated).
    out = bytearray()
    i = 0
    while i < len(quoted):
        pair = bytes(quoted[i:i + 2])
        if pair in _FMT:
            out += _FMT[pair]
            i += 2
        else:
            out.append(quoted[i])
            i += 1
    return bytes(out)


def matches(secs, output):
    """Does `output` (bytes, merged stdout+stderr) satisfy the test's expectation?"""
    out = php_trim(output).replace(b"\r\n", b"\n")
    if b"EXPECT" in secs:
        want = php_trim(secs[b"EXPECT"]).replace(b"\r\n", b"\n")
        return out == want
    for name in (b"EXPECTF", b"EXPECTREGEX"):
        if name in secs:
            want = php_trim(secs[name]).replace(b"\r\n", b"\n")
            pat = expectf_to_regex(want) if name == b"EXPECTF" else want
            try:
                return re.fullmatch(pat, out, re.S) is not None
            except re.error:
                return False
    return False


_SECTION = re.compile(rb"^--([_A-Z]+)--")
_DONE = re.compile(rb"^===DONE===\s*$")


def sections(path):
    """Split a .phpt into {SECTION_NAME: bytes}, as TestFile::readFile does."""
    with open(path, "rb") as f:
        lines = f.readlines()
    if not lines or not lines[0].startswith(b"--TEST--"):
        return {}
    secs = {}
    cur = b"TEST"
    secfile = False
    done = False
    for line in lines[1:]:
        m = _SECTION.match(line)
        if m:
            cur = m.group(1)
            secs[cur] = b""
            secfile = cur in (b"FILE", b"FILEEOF", b"FILE_EXTERNAL")
            done = False
            continue
        if done:
            continue
        secs[cur] = secs.get(cur, b"") + line
        if secfile and _DONE.match(line):
            done = True
    if b"FILEEOF" in secs:  # FILEEOF drops trailing newlines
        secs[b"FILE"] = re.sub(rb"[\r\n]+$", b"", secs.pop(b"FILEEOF"))
    elif b"FILE" in secs:  # run-tests drops a trailing ===DONE=== marker
        secs[b"FILE"] = re.sub(rb"===DONE===\s*$", b"", secs[b"FILE"])
    return secs


_EXT_LOCK = threading.Lock()
_EXT_LOADED = None


def loaded_extensions():
    """Lowercased extension names the reference reports, computed once."""
    global _EXT_LOADED
    with _EXT_LOCK:
        if _EXT_LOADED is None:
            p = subprocess.run(
                [REF, "-n", "-r", 'echo implode(",", get_loaded_extensions());'],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            _EXT_LOADED = {e.strip().lower()
                           for e in p.stdout.decode("utf-8", "replace").split(",")}
            if "zend opcache" in _EXT_LOADED:
                _EXT_LOADED.add("opcache")
        return _EXT_LOADED


def missing_extension(secs):
    """First --EXTENSIONS-- entry the reference does not have, if any."""
    want = [w.lower() for w in secs.get(b"EXTENSIONS", b"").decode("utf-8", "replace").split()]
    loaded = loaded_extensions()
    for w in want:
        if w not in loaded:
            return w
    return None


def ini_args(secs, cwd):
    """--INI-- as `-d k=v` args. Returns (args, skip_reason).

    Mirrors run-tests.php: {PWD} and {TMP} are substituted, {MAIL:path} becomes
    a tee command, and a missing {ENV:NAME} skips the test.
    """
    raw = secs.get(b"INI")
    if not raw:
        return [], None
    txt = (raw.decode("utf-8", "surrogateescape")
           .replace("{PWD}", cwd)
           .replace("{TMP}", tempfile.gettempdir()))
    txt = re.sub(r"\{MAIL:(\S+)\}", r"tee \1 >/dev/null", txt)
    missing = []

    def env_sub(m):
        value = os.environ.get(m.group(1))
        if value is None:
            missing.append(m.group(1))
            return ""
        return value

    txt = re.sub(r"\{ENV:(\S+)\}", env_sub, txt)
    if missing:
        return [], "environment variable %s is not set" % missing[0]
    args = []
    for line in txt.replace("\r\n", "\n").replace("\r", "\n").split("\n"):
        if "=" not in line:
            continue
        name, value = line.split("=", 1)
        args += ["-d", "%s=%s" % (name.strip(), value.strip())]
    return args, None


def env_for(secs, cwd, interpreter_from=None):
    """Child environment: ours, plus the --ENV-- section with {PWD} substituted.

    run-tests.php also pins the CGI variables and TZ; we deliberately do not,
    because the differential compares the two interpreters against each other
    and both would then see the same values either way.

    `TEST_PHP_EXECUTABLE` names the interpreter for this side. Support files
    and tests like proc_open_bug60120 spawn helpers through it. `-p` selects a
    rig binary so FPM's tester.inc can find `<dir>/../sbin/php-fpm`; without
    `-p` the harness still pins each side to REF / PHP_RS (same as run-tests.php).
    """
    env = dict(os.environ)
    if interpreter_from:
        env["TEST_PHP_EXECUTABLE"] = interpreter_from
        env["TEST_PHP_EXECUTABLE_ESCAPED"] = shlex.quote(interpreter_from)
        env["TEST_PHP_EXTRA_ARGS"] = ""
    txt = secs.get(b"ENV", b"").decode("utf-8", "surrogateescape")
    for line in txt.replace("{PWD}", cwd).replace("\r\n", "\n").split("\n"):
        name, sep, value = line.partition("=")
        if sep and name.strip():
            env[name.strip()] = value.strip()
    # run-tests.php passes this map through proc_open's php_array_to_envp,
    # which omits empty values (including explicit --ENV-- overrides).
    return {name: value for name, value in env.items() if value != ""}


class RunOutput(bytes):
    """Merged output with its exit status; remains bytes for existing callers."""
    def __new__(cls, output, returncode):
        value = super().__new__(cls, output)
        value.returncode = returncode
        return value


def _kill_process_tree(process):
    """Stop a timed-out driver whose test must inherit our process group."""
    try:
        os.kill(process.pid, signal.SIGSTOP)
    except ProcessLookupError:
        return
    try:
        snapshot = subprocess.run(
            ["ps", "-axo", "pid=,ppid="],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            check=True,
            timeout=2,
        ).stdout
        children = {}
        for line in snapshot.splitlines():
            pid, parent = map(int, line.split())
            children.setdefault(parent, []).append(pid)
        descendants = [process.pid]
        for pid in descendants:
            descendants.extend(children.get(pid, ()))
        for pid in reversed(descendants[1:]):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    finally:
        process.kill()


def run(cmd, cwd, timeout, env=None, *, inherit_process_context=False):
    """Run one command, merged stdout+stderr, no stdin; None on timeout."""
    with subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          start_new_session=not inherit_process_context, env=env) as process:
        try:
            output, _ = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            # FPM and CLI-server fixtures launch children that can outlive
            # a killed PHP driver and occupy the next test's listening port.
            if inherit_process_context:
                _kill_process_tree(process)
            else:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            process.wait()
            return None
        return RunOutput(output, process.returncode)


def _write(path, data):
    """Atomic write, so a concurrent run never sees a half-written file."""
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), prefix=".phpt-tmp")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise


def _first_diff(ref, got):
    rl = [l for l in ref.split(b"\n") if l.strip()]
    gl = [l for l in got.split(b"\n") if l.strip()]
    for i in range(max(len(rl), len(gl))):
        a = rl[i] if i < len(rl) else b"<eof>"
        b = gl[i] if i < len(gl) else b"<eof>"
        if a != b:
            return "ref: %r\n      got: %r" % (a[:160], b[:160])
    return ""


# run-tests.php's ini_overwrites, passed to every interpreter invocation. The
# reference's output depends on them: with the built-in default a fatal error
# also prints a "Stack trace:" that the tests' EXPECTF do not allow.
_DEFAULT_INI = []
for _s in (
    "output_handler=",
    "open_basedir=",
    "disable_functions=",
    "output_buffering=Off",
    "error_reporting=32767",
    "fatal_error_backtraces=Off",
    "display_errors=1",
    "display_startup_errors=1",
    "log_errors=0",
    "html_errors=0",
    "track_errors=0",
    "report_zend_debug=0",
    "docref_root=",
    "docref_ext=.html",
    "error_prepend_string=",
    "error_append_string=",
):
    _DEFAULT_INI += ["-d", _s]


def _check_locked(secs, path, d, timeout, verbose):
    base = os.path.basename(path)[:-5]
    test_file = os.path.join(d, base + ".php")
    skip_file = os.path.join(d, base + ".skip.php")
    clean_file = os.path.join(d, base + ".clean.php")
    # Lock the .phpt itself, so two processes running this suite in place (the
    # normal case: every agent tests against the same php-src checkout) cannot
    # overwrite each other's <base>.php. A per-test lock, not a per-directory
    # one, so tests in one directory still run in parallel.
    lock = open(path, "rb")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX)
        _write(test_file, secs[b"FILE"])
        # Each side sees its own interpreter in TEST_PHP_EXECUTABLE (run-tests.php
        # always sets it). `-p` overrides the php-rs side so support files can
        # find a matching php-fpm next to a rig binary (`<dir>/../sbin`).
        env = env_for(secs, d, REF)
        bin_env = env_for(secs, d, BIN_INTERPRETER or BIN)
        # Both sides must see the same group and session when exposing them via POSIX.
        inherit_context = b"posix" in secs.get(b"EXTENSIONS", b"").lower().split()

        def run_test(cmd, test_env):
            return run(cmd, d, timeout, test_env, inherit_process_context=inherit_context)

        skip = None
        if b"SKIPIF" in secs:
            skip = secs[b"SKIPIF"]
            _write(skip_file, skip)
            # SKIPIF decides for php-rs, so it sees the same environment
            out = run_test([REF, "-n"] + _DEFAULT_INI + [skip_file], bin_env)
            os.unlink(skip_file)
            if out is None:
                return ("fail", path, "reference SKIPIF timed out")
            if php_trim(out)[:4].lower() == b"skip":
                reason = php_trim(out)[4:].strip().decode("utf-8", "replace")
                return ("skip", path, reason)
        ini, why = ini_args(secs, d)
        if why:
            return ("skip", path, why)
        clean = None
        if b"CLEAN" in secs:
            # run-tests.php runs CLEAN with the harness defaults, not the test's
            # --INI--; CLEAN's own output is ignored. Both interpreters here run
            # the same FILE in the same directory, so the reference's leftovers
            # are cleaned up before php-rs runs (the suite's second CLEAN below
            # is then a no-op).
            clean = php_trim(secs[b"CLEAN"])
            _write(clean_file, clean)
        # --ARGS-- follows ` -- ` on the command line (run-tests.php:2305);
        # `-f` is what makes the `--` separate the script from the arguments
        args = ["--"] + shlex.split(secs[b"ARGS"].decode("utf-8", "surrogateescape")) \
            if b"ARGS" in secs else []
        ref = run_test([REF, "-n"] + _DEFAULT_INI + ini
                  + (["-f", test_file] if args else [test_file]) + args,
                  env)
        if clean is not None:
            run_test([REF, "-n"] + _DEFAULT_INI + [clean_file], env)
            if skip is not None:
                # run-tests.php runs SKIPIF once per test *run*; the CLEAN above
                # may have dropped a fixture SKIPIF created (a user, a table),
                # so recreate the preconditions php-rs's run expects
                _write(skip_file, skip)
                run_test([REF, "-n"] + _DEFAULT_INI + [skip_file], bin_env)
                os.unlink(skip_file)
        # A CLEAN section may unlink the script itself (it lives at
        # __DIR__/<base>.php here); recreate it for php-rs's run
        if not os.path.exists(test_file):
            _write(test_file, secs[b"FILE"])
        got = run_test([BIN, "-n"] + _DEFAULT_INI + ini + ["--run", test_file] + args, bin_env)
        if clean is not None:
            run_test([REF, "-n"] + _DEFAULT_INI + [clean_file], env)
    finally:
        for f in (test_file, skip_file, clean_file):
            if os.path.exists(f):
                os.unlink(f)
        lock.close()  # releases the flock
    # Timeouts are verdicts, not equality: both sides were checked for one, so
    # a hung php-rs is never reported as a pass or a skip.
    if got is None:
        return ("fail", path, "php-rs timed out")
    if ref is None:
        return ("fail", path, "reference timed out (raise -t)")
    same_exit = ref.returncode == got.returncode
    if ref == got and same_exit:
        return ("pass", path, "")
    detail = _first_diff(ref, got) if verbose else ""
    if verbose and not same_exit:
        detail += "\n      exit status: ref %d, got %d" % (ref.returncode, got.returncode)
    if not matches(secs, ref):
        return ("stale", path, detail)
    return ("fail", path, detail)


def check(path, timeout=DEFAULT_TIMEOUT, verbose=False):
    """Verdict for one test.

    pass  output and exit status match the reference
    fail  output or exit status differs and the reference agrees with the test;
          also a timeout on either side
    skip  unsupported section, reference lacks a required extension, or the
          reference SKIPIF says skip
    stale the outputs differ but the reference also disagrees with the test's
          own EXPECT/EXPECTF/EXPECTREGEX -- a php-src problem, not ours.
          XFAIL tests land here rather than needing special handling.
    """
    try:
        secs = sections(path)
    except OSError as e:
        return ("skip", path, "unreadable: %s" % e)
    if b"FILE" not in secs:
        return ("skip", path, "no --FILE--")
    bad = UNSUPPORTED & {k.decode() for k in secs}
    if bad:
        return ("skip", path, "unsupported section --%s--" % sorted(bad)[0])
    ext = missing_extension(secs)
    if ext:
        return ("skip", path, "reference lacks extension %s" % ext)
    return _check_locked(secs, path, os.path.dirname(os.path.abspath(path)), timeout, verbose)


def collect(paths):
    files = []
    for p in paths:
        if os.path.isdir(p):
            for dp, _, fs in os.walk(p):
                files += [os.path.join(dp, f) for f in fs if f.endswith(".phpt")]
        else:
            files.append(p)
    return sorted(files)


def self_test():
    """Assert the EXPECTF translation against cases verified with the reference.

    The expected strings here were produced by running php-src's own
    expectf_to_regex() under /opt/homebrew/bin/php; no php-src checkout or
    reference binary is needed to run this.
    """
    n = 0

    def eq(got, want, what):
        nonlocal n
        n += 1
        assert got == want, "%s\n  got:  %r\n  want: %r" % (what, got, want)

    sep = preg_quote(os.sep.encode())  # %e on this platform
    eq(_FMT[b"%e"], sep, "%e is DIRECTORY_SEPARATOR, quoted")
    if os.sep == "/":
        eq(_FMT[b"%e"], rb"\/", "%e on POSIX")
    eq(preg_quote(b"/"), rb"\/", "preg_quote escapes the delimiter")
    eq(preg_quote(b"\x00"), rb"\000", "preg_quote NUL")
    eq(preg_quote(b".\\+*?[^]$(){}=!<>|:-#"), rb"\.\\\+\*\?\[\^\]\$\(\)\{\}\=\!\<\>\|\:\-\#",
       "preg_quote metacharacters")
    eq(preg_quote(b"a b-c&~'\",;%_"), b"a b\\-c&~'\",;%_", "preg_quote leaves the rest alone")

    t = expectf_to_regex
    eq(t(b"x%ay"), rb"x.+?y", "%a is non-greedy")
    eq(t(b"x%Ay"), rb"x.*?y", "%A is non-greedy")
    eq(t(b"%rfoo.*bar%r"), rb"(foo.*bar)", "%r body is unquoted")
    eq(t(b"%r(.)%r"), rb"((.))", "%r body keeps raw groups")
    eq(t(b"%r%dz%r"), rb"(\d+z)", "placeholders inside %r are still translated")
    eq(t(b"50%"), b"50%", "literal % at end of line")
    eq(t(b"100%%"), b"100%%", "%% is two literal percents")
    eq(t(b"100%%d"), rb"100%\d+", "%%d is a literal percent then %d")
    eq(t(b"a%0b"), rb"a\x00b", "%0 is NUL")
    eq(t(b"%q"), b"%q", "unknown placeholder is literal")
    eq(t(b"%D"), b"%D", "placeholders are case-sensitive")
    eq(t(b"a%r"), b"a%r", "unbalanced %r is literal")
    eq(t(b"a%rb%rc%r"), b"a(b)c%r", "odd %r count")
    eq(t(b"%r%%r%r"), b"(%)%r", "%%r inside %r")
    eq(t(b"%s %S %w %i %d %x %c"),
       rb"[^\r\n]+ [^\r\n]* \s* [+-]?\d+ \d+ [0-9a-fA-F]+ .", "line and scalar placeholders")
    eq(t(b"%f"), rb"[+-]?(?:\d+|(?=\.\d))(?:\.\d+)?(?:[Ee][+-]?\d+)?", "%f")
    eq(t(b"a%eb"), b"a" + sep + b"b", "%e in context")
    eq(t(b"a%eb\r\nc"), b"a" + sep + b"b\nc", "CRLF folded to LF")

    eq(php_trim(b"\n \tx \t\n"), b"x", "php_trim both ends")
    eq(php_trim(b" \x0b\x00x\x00\x0b "), b"x", "php_trim strips NUL and vertical tab")
    eq(php_trim(b" \x0c abc \x0c "), b"\x0c abc \x0c", "php_trim does not strip form feed")
    eq(php_trim(b"a\x1cb"), b"a\x1cb", "php_trim does not strip \\x1c")

    def m(sec, out, want, what):
        eq(matches(sec, out), want, what)

    m({b"EXPECT": b"\nhello\n"}, b"hello\n\n", True, "EXPECT trims both sides")
    m({b"EXPECT": b"a b"}, b"a b", True, "EXPECT exact")
    m({b"EXPECT": b"a b"}, b"a  b", False, "EXPECT is not whitespace-insensitive")
    m({b"EXPECT": b"a"}, b"a\r\n", True, "CRLF output trims")
    m({b"EXPECTF": b"string(%d) \"x\""}, b'string(10) "x"', True, "EXPECTF %d")
    m({b"EXPECTF": b"a%ab"}, b"axxb", True, "%a matches non-greedily")
    m({b"EXPECTF": b"a%ab"}, b"axx", False, "%a must still match")
    m({b"EXPECTF": b"%aX"}, b"aaX", True, "non-greedy %a backtracks to the literal")
    m({b"EXPECTF": b"%s"}, b"a\nb", False, "%s does not cross lines")
    m({b"EXPECTF": b"%S"}, b"", True, "%S matches empty")
    m({b"EXPECTF": rb"%r\d+%r"}, b"123", True, "%r regex is live")
    m({b"EXPECTF": rb"%r\d+%r"}, b"abc", False, "%r regex still anchors")
    m({b"EXPECTF": b"100%"}, b"100%", True, "trailing literal percent")
    m({b"EXPECTF": b"a%0b"}, b"a\x00b", True, "%0 matches NUL")
    m({b"EXPECTF": b"in %s%efoo.php on line %d"}, b"in /tmp/x/foo.php on line 3", True,
      "%s %e %d together")
    m({b"EXPECTREGEX": b"a.*b"}, b"axxb", True, "EXPECTREGEX is raw")
    m({b"EXPECTREGEX": b"a.b"}, b"a\nb", True, "EXPECTREGEX uses /s")
    m({b"EXPECTREGEX": b"a"}, b"ab", False, "EXPECTREGEX is anchored at both ends")
    m({}, b"", False, "no expectation matches nothing")

    eq(ini_args({}, "/x")[0], [], "no --INI-- means no -d args")
    eq(ini_args({b"INI": b"a=1\nb = 2\nno equals\n\n"}, "/x")[0],
       ["-d", "a=1", "-d", "b=2"], "--INI-- becomes -d args, '=' lines only")
    eq(ini_args({b"INI": b"p={PWD}/f"}, "/x")[0], ["-d", "p=/x/f"], "{PWD} substituted")
    eq(ini_args({b"INI": b"m={MAIL:/x/y}"}, "/x")[0],
       ["-d", "m=tee /x/y >/dev/null"], "{MAIL:} becomes a tee command")
    os.environ["PHPT_SELFTEST_VAR"] = "v"
    eq(ini_args({b"INI": b"e={ENV:PHPT_SELFTEST_VAR}"}, "/x")[0], ["-d", "e=v"],
       "{ENV:} substituted")
    eq(ini_args({b"INI": b"e={ENV:PHPT_SELFTEST_UNSET}"}, "/x")[1],
       "environment variable PHPT_SELFTEST_UNSET is not set", "missing {ENV:} skips")

    os.environ["PHPT_SELFTEST_VAR"] = "keep"
    env = env_for({b"ENV": b"A=1\nB={PWD}/d\n"}, "/x")
    eq((env["A"], env["B"], env["PHPT_SELFTEST_VAR"]), ("1", "/x/d", "keep"),
       "--ENV-- adds to the inherited environment")
    env = env_for({}, "/x", "/path with spaces/php")
    eq(shlex.split(env["TEST_PHP_EXECUTABLE_ESCAPED"]), [env["TEST_PHP_EXECUTABLE"]],
       "subprocess tests use the selected interpreter with shell quoting")
    eq("TEST_PHP_EXTRA_ARGS" in env, False,
       "subprocess tests do not inherit unrelated CLI flags")
    env = env_for({b"ENV": b"PHPT_SELFTEST_VAR=\nZERO=0\n"}, "/x")
    eq("PHPT_SELFTEST_VAR" in env, False, "empty --ENV-- replaces inheritance with absence")
    eq(env["ZERO"], "0", "zero is a nonempty environment value")

    with tempfile.TemporaryDirectory() as td:
        p = os.path.join(td, "t.phpt")
        with open(p, "wb") as f:
            f.write(b"--TEST--\nx\n--FILE--\n<?php echo 1;\n===DONE===\nnot code\n"
                    b"--EXPECTF--\n1\n--CLEAN--\n<?php ?>\n")
        s = sections(p)
        eq(s[b"FILE"], b"<?php echo 1;\n", "===DONE=== ends FILE")
        eq(s[b"EXPECTF"], b"1\n", "sections split")
        eq(b"CLEAN" in s, True, "CLEAN parsed")
        with open(p, "wb") as f:
            f.write(b"--TEST--\nx\n--FILEEOF--\n<?php echo 1;\n\n\r\n--EXPECT--\n1\n")
        eq(sections(p)[b"FILE"], b"<?php echo 1;", "FILEEOF strips trailing newlines")
        with open(p, "wb") as f:
            f.write(b"--FILE--\n<?php ?>\n--EXPECT--\n1\n")
        eq(sections(p), {}, "missing --TEST-- is not a test")

        # End-to-end verdicts against stub interpreters: catches the timeout
        # ordering (a hung php-rs must not read as pass/skip) and the stale rule.
        global REF, BIN
        real = REF, BIN
        stub = os.path.join(td, "stub.sh")
        with open(stub, "w") as f:
            f.write('#!/bin/sh\nfor a in "$@"; do [ "$a" = --run ] && exec cat got.out; done\n'
                    "exec cat ref.out\n")
        os.chmod(stub, 0o755)
        slow = os.path.join(td, "slow.sh")
        with open(slow, "w") as f:
            f.write("#!/bin/sh\nsleep 5\n")
        os.chmod(slow, 0o755)
        different_exit = os.path.join(td, "exit2.sh")
        with open(different_exit, "w") as f:
            f.write("#!/bin/sh\ncat got.out\nexit 2\n")
        os.chmod(different_exit, 0o755)
        t = os.path.join(td, "case.phpt")
        with open(t, "wb") as f:
            f.write(b"--TEST--\nx\n--FILE--\n<?php ?>\n--EXPECT--\nok\n")

        def verdict(ref_body, got_body, want, what, ref_stub=stub, bin_stub=stub):
            global REF, BIN
            for name, body in (("ref.out", ref_body), ("got.out", got_body)):
                with open(os.path.join(td, name), "w") as f:
                    f.write(body)
            REF, BIN = ref_stub, bin_stub
            eq(check(t, 1)[0], want, what)

        try:
            verdict("ok\n", "ok\n", "pass", "identical output passes")
            verdict("ok\n", "ok\n", "fail", "equal output with different exit status fails",
                    bin_stub=different_exit)
            verdict("ok\n", "bad\n", "fail", "mismatch that matches EXPECT fails")
            verdict("bad\n", "worse\n", "stale", "mismatch the reference also fails is stale")
            verdict("ok\n", "ok\n", "fail", "hung php-rs is a failure, not a pass",
                    bin_stub=slow)
            verdict("ok\n", "ok\n", "fail", "hung reference is a failure, not a skip",
                    ref_stub=slow)
        finally:
            REF, BIN = real

        for inherit in (False, True):
            child = f'(: > child-started-{inherit}; sleep 2; : > child-survived-{inherit}) & wait'
            eq(run(["/bin/sh", "-c", child], td, 0.5, inherit_process_context=inherit),
               None, "driver times out")
            eq(os.path.exists(os.path.join(td, f"child-started-{inherit}")), True,
               "driver launched a child before timing out")
        time.sleep(2)
        for inherit in (False, True):
            eq(os.path.exists(os.path.join(td, f"child-survived-{inherit}")), False,
               "timeout stops the driver's child")
        if hasattr(os, "getsid"):
            identity = f"{os.getpgrp()} {os.getsid(0)}\n".encode()
            reader = "import os; print(os.getpgrp(), os.getsid(0))"
            eq(run([sys.executable, "-c", reader], td, 1, inherit_process_context=True),
               identity, "POSIX driver sees the harness process group and session")

    print("self-test OK: %d checks" % n)


def main(argv):
    import argparse
    ap = argparse.ArgumentParser(description="Run .phpt files through php-rs and the reference.")
    ap.add_argument("paths", nargs="*")
    ap.add_argument("-j", type=int, default=os.cpu_count() or 1)
    ap.add_argument("-t", type=float, default=DEFAULT_TIMEOUT,
                    help="per-test timeout in seconds (default %(default)s)")
    ap.add_argument("-v", action="store_true", help="show each failure's first diff")
    ap.add_argument("-o", help="write failing test paths here")
    ap.add_argument("-p", metavar="PHP_RS_PATH",
                    help="TEST_PHP_EXECUTABLE for support files that locate "
                         "siblings of the interpreter (FPM's tester.inc)")
    ap.add_argument("--self-test", action="store_true",
                    help="check the EXPECTF translation; needs no php-src")
    a = ap.parse_args(argv)
    global BIN_INTERPRETER
    BIN_INTERPRETER = a.p
    if a.self_test:
        self_test()
        return 0
    if not a.paths:
        ap.error("give one or more .phpt files or directories")
    for name, path in (("REF_PHP", REF), ("PHP_RS", BIN)):
        if not os.access(path, os.X_OK):
            ap.error("%s is not executable: %s" % (name, path))
    files = collect(a.paths)
    if not files:
        ap.error("no .phpt files found")
    loaded_extensions()  # resolve once, before the threads start
    t0 = time.time()
    with ThreadPoolExecutor(a.j) as ex:
        res = list(ex.map(lambda p: check(p, a.t, a.v), files))
    n = {"pass": 0, "fail": 0, "skip": 0, "stale": 0}
    fails = []
    for st, p, detail in res:
        n[st] += 1
        if st == "fail":
            fails.append(p)
            if a.v:
                print("FAIL", p, "\n      " + detail)
        elif st in ("stale", "skip") and a.v:
            print(st.upper(), p, ("  " + detail) if detail else "")
    if a.o:
        with open(a.o, "w") as f:
            f.write("\n".join(fails) + ("\n" if fails else ""))
    print("passed %(pass)d, failed %(fail)d, skipped %(skip)d, stale %(stale)d"
          % n + "  (%.1fs)" % (time.time() - t0))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
