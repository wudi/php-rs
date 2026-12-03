# Package-Level Capability Sandbox (`--policy`)

The php-rs capability sandbox applies least-privilege policies to the root
application (`root`) and to each third-party Composer package
(`vendor/<org>/<pkg>`). It provides package-level controls for process
execution, network access, filesystem access, environment variables,
`eval` and `FFI`, with a capability model similar to Deno and WASI.
The runtime enforces permissions independently of package source code.

Load a policy at runtime with `--policy` or
`PHPRS_SANDBOX_POLICY` in the CLI, worker pool, HTTP server or FPM. The
`php-rs build --bundle ... --policy sandbox.json` command can also embed a
policy in a single-file native executable (`.prx` v2).

---

## Why package-level permissions matter

By default, PHP code installed with Composer runs with the application's
process privileges. Even a dependency used only for date formatting can
read files such as `.env` or `/etc/passwd`, retrieve environment variables
through `getenv('DB_PASSWORD')`, or call process and network functions such
as `shell_exec()`, `proc_open()`, `curl_exec()` or `fsockopen()`.

PHP settings such as `open_basedir` and `disable_functions` apply globally.
They affect the application and its legitimate logging and HTTP libraries
as well as the dependencies being restricted. php-rs uses its call frames
and builtin dispatch to enforce a policy for each package.

---

## Architecture

The sandbox policy is implemented in
[crates/php-engine/src/sandbox.rs](../crates/php-engine/src/sandbox.rs).

### Default execution path

The VM stores an optional policy in `pub sandbox: Option<Arc<SandboxPolicy>>`.
When the policy is absent, a predictable `if vm.sandbox.is_some()` branch
skips policy evaluation. Package classification reuses the
`OpArray::filename` already available on user frames, preserving the
`OpArray` and `Frame` layouts.

### Package classification

`SandboxPolicy::classify_filename()` assigns package identity to a user-frame
filename in this order.

1. **Strip the eval suffix.** Removing `(<line>) : eval()'d code` makes
   evaluated code inherit the caller's package identity.
2. **Apply `path_prefixes`.** The longest configured prefix wins. For example,
   `"libs/legacy/" -> "internal/legacy"` assigns an internal library to its
   own package.
3. **Recognize Composer paths.** Extract `vendor/<org>/<pkg>` from a filesystem
   path such as `/srv/app/vendor/monolog/monolog/...` or from a bundle path such
   as `prx://app/vendor/monolog/monolog/...`. The package ID is the lowercase
   `<org>/<pkg>`.
4. **Assign the root identity.** Remaining application files belong to
   `"root"`.

### Call-stack permissions and confused-deputy defense

A privileged application helper can be called by a less privileged
dependency. To enforce that dependency's policy through helpers, reflection,
and callbacks, php-rs checks every active user frame. It examines the package
identities in `vm.frames` and skips internal builtin frames.

An operation is allowed only if every package on the stack allows it. If any
package denies the operation, php-rs raises an `\Error` that names the
package that denied access.

```text
Error: Sandbox violation [package=evil/stealer]: filesystem read of '/app/.env' is blocked by deny_paths
```

### Enforcement points

| Capability | JSON key | Enforcement point in `crates/php-engine` | Checks |
|---|---|---|---|
| Process execution | `exec` (`bool`) | `Vm::do_call` ([vm/calls.rs](../crates/php-engine/src/vm/calls.rs)) | Covers `exec`, `shell_exec` including backtick expressions, `system`, `passthru`, `proc_open`, `popen` and `pcntl_exec`. |
| Dynamic evaluation | `eval` (`bool`) | `op_include_or_eval` ([vm/include.rs](../crates/php-engine/src/vm/include.rs)) | Checks `kind == 5` before parsing or compiling the code. |
| FFI | `ffi` (`bool`) | `Vm::do_call` ([vm/calls.rs](../crates/php-engine/src/vm/calls.rs)) | Checks static and instance `FFI::*` methods. |
| Filesystem reads and writes | `fs_read` and `fs_write` (`bool` or path prefix list), plus `deny_paths` | `open_wrapper_ex` ([streams.rs](../crates/php-engine/src/builtins/streams.rs)), `mkdir`, `rmdir` and `unlink` ([fs.rs](../crates/php-engine/src/builtins/fs.rs)), and `curl_exec` with `file://` | `fs::expand_filepath()` normalizes paths and resolves symlinks before checking access, including traversal paths such as `logs/../.env` and macOS aliases such as `/tmp` and `/private/tmp`. `deny_paths` takes precedence over allowlists. Read-only `prx://` assets are readable by default. |
| Network access | `net` (`bool` or a list of hostnames and IP addresses, including patterns such as `*.example.com`) | `http://` and `https://` ([streams.rs](../crates/php-engine/src/builtins/streams.rs)), `stream_socket_client`, `fsockopen` and `pfsockopen` ([sockets.rs](../crates/php-engine/src/builtins/sockets.rs)), `socket_connect` ([sockext.rs](../crates/php-engine/src/builtins/sockext.rs)), `curl_exec` ([curl.rs](../crates/php-engine/src/builtins/curl.rs)), plus DNS and socket connection functions in `do_call` | Enforcement covers direct libcurl access through `curl_exec` and direct libc lookup through `gethostbyname`. cURL `file://` URLs supplied by `CURLOPT_URL` use filesystem checks. |
| Environment variables | `env_read` (`bool` or a list of key prefixes) and `env_write` (`bool`) | `getenv` ([errfuncs.rs](../crates/php-engine/src/builtins/errfuncs.rs)) and `putenv` in `do_call` | A prefix allowlist such as `["LOG_"]` blocks environment enumeration through argumentless `getenv()`. |

---

## Policy configuration and usage

### Write `sandbox.json`

```json
{
  "default_vendor": {
    "exec": false,
    "eval": false,
    "ffi": false,
    "net": false,
    "env_read": false,
    "env_write": false,
    "fs_read": true,
    "fs_write": false,
    "deny_paths": [".env", ".env.local", "/etc/passwd", "/etc/shadow"]
  },
  "packages": {
    "root": {
      "exec": true,
      "eval": true,
      "net": true,
      "env_read": true,
      "fs_read": true,
      "fs_write": true
    },
    "monolog/monolog": {
      "fs_write": ["/var/log/app"],
      "env_read": ["LOG_"]
    },
    "guzzlehttp/guzzle": {
      "net": ["api.stripe.com", "*.googleapis.com"]
    }
  },
  "path_prefixes": {
    "libs/legacy/": "internal/legacy"
  }
}
```

**Policy inheritance**

- Unspecified fields for `"root"` default to allow.
- Vendor packages inherit unspecified fields from `"default_vendor"`.
- A vendor package's `deny_paths` are combined with
  `default_vendor.deny_paths`. Entries starting with `/` match absolute
  path prefixes. Entries such as `.env` match a file or directory name
  anywhere in the path.

### Enable the policy

```bash
# 1) Enable in the CLI, optionally alongside --index.
php-rs --index app.idx --policy sandbox.json app.php

# 2) Use the environment variable for all SAPIs, including CLI, workers,
#    the builtin HTTP server and FPM.
export PHPRS_SANDBOX_POLICY=/etc/myapp/sandbox.json
php-rs -S 127.0.0.1:8080 -t public
php-fpm -y php-fpm.conf -F

# 3) Embed the policy in the executable alongside the application.
php-rs build --bundle app.php \
  --composer --no-dev \
  --policy sandbox.json \
  -o dist/myapp

# Inspect the executable for an embedded policy.
php-rs bundle info dist/myapp
```

---

## End-to-end tests

The integration test uses a multi-package project containing `root`,
`vendor/monolog/monolog` and `vendor/evil/stealer`. It checks both the
CLI with `--index --policy` and a single-file executable with an embedded
policy. The executable test removes the external `vendor/` directory and
`sandbox.json` before running. [Sandbox integration tests](../crates/php-cli/tests/sandbox.rs)

- The root application can read `.env`, fetch
  `getenv('DB_PASSWORD')` and call `shell_exec`.
- `monolog/monolog` can write to its allowed log directory and read
  `LOG_LEVEL`. Writes outside that directory are blocked.
- For `evil/stealer`, the tests verify that policy checks block direct and
  traversal-based reads of `.env`, environment reads, process execution,
  `eval`, network operations through `file_get_contents`,
  `fsockopen` and `curl_exec`, and access through the root application's
  `root_read_helper()`.
