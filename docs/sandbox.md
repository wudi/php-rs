# Package-Level Capability Security Sandbox (`--policy`)

`php-rs` 内置了**包级最小权限能力沙箱（Capability Sandbox）**，让 PHP 运行时首次具备类似 Deno / WASI 的供应链安全防御能力：可以对根应用（`root`）与每一个第三方 Composer 依赖包（`vendor/<org>/<pkg>`）分别授予精细的进程、网络、文件系统、环境变量、`eval` 与 `FFI` 权限，而**无需修改任何第三方包源码**。

安全策略既可以通过 `--policy` / `PHPRS_SANDBOX_POLICY` 在 CLI / Worker / HTTP Server / FPM 中动态挂载，也可以通过 `php-rs build --bundle ... --policy sandbox.json` **直接固化进单文件原生可执行程序**（`.prx` v2）。

---

## 一、设计动机：为什么传统 PHP 防不住供应链投毒？

在传统 PHP + Composer 生态中，只要通过 `composer require` 安装了一个哪怕只做日期格式化的小包，该包就自动拥有与主应用完全等同的最高权限：
- 可以随时读取 `.env`、`/etc/passwd` 或 `getenv('DB_PASSWORD')`；
- 可以静默调用 `shell_exec()`、`proc_open()`、`curl_exec()` 或 `fsockopen()` 把凭据外传；
- 传统的 `open_basedir` 与 `disable_functions` 是**全局一刀切**的：一旦对全局禁用 `exec()` 或限制 `open_basedir`，主应用和合法的日志/HTTP 库自己也会瘫痪。

`php-rs` 的包级沙箱利用 Rust 引擎对调用栈帧和底层 builtin 分发入口的完全控制，把安全边界从“整个进程”细化到了**单个依赖包**。

---

## 二、核心设计原理

实现位于 [crates/php-engine/src/sandbox.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/sandbox.rs)。

### 1. 零成本默认路径（`php -n` 零开销）
- `Vm` 仅增加一个 `pub sandbox: Option<Arc<SandboxPolicy>>` 字段，未启用沙箱时每处检查都是一条可预测的 `if vm.sandbox.is_some()` 分支，**对普通运行模式零性能回退、零内存增长、零行为差异**。
- 不修改 `OpArray` 或 `Frame` 的内存布局——直接复用每个用户栈帧已有的 `OpArray::filename`。

### 2. 包归属识别（支持 OS 路径、`.prx` 虚拟路径与 `eval()`）
`SandboxPolicy::classify_filename()` 对用户帧的文件路径按以下优先级归类：
1. **剥离 `eval()` 后缀**：自动去掉 `(<line>) : eval()'d code`，确保 `eval()` 继承发起方的包身份而无法逃逸。
2. **自定义 `path_prefixes`**：按最长前缀匹配自定义内部目录（如 `"libs/legacy/" -> "internal/legacy"`）。
3. **标准 Composer 布局**：从任意 OS 路径（`/srv/app/vendor/monolog/monolog/...`）或单文件虚拟路径（`prx://app/vendor/monolog/monolog/...`）中提取 `vendor/<org>/<pkg>` 并小写化为 `<org>/<pkg>`。
4. **根应用**：其余所有业务文件归属 `"root"`。

### 3. 防混淆代理人（Confused-Deputy Defense）：全调用栈权限交集
如果仅检查栈顶帧，恶意依赖包 `evil/stealer` 就可以通过调用主应用里的辅助函数（如 `root_read_helper('.env')`）或反射/回调实现权限提升。

`php-rs` 的沙箱采用**调用栈交集模型**：每次执行敏感操作时遍历 `vm.frames` 上所有活跃的用户帧（跳过内部 builtin 帧），提取涉及的全部逻辑包集合——**只有当调用栈上的每一个包都允许该操作时才放行**；只要栈上任意一个包无权，立即抛出带具体违规包名的 `\Error`：

```text
Error: Sandbox violation [package=evil/stealer]: filesystem read of '/app/.env' is blocked by deny_paths
```

### 4. 全链路拦截收口与防绕过设计

| 能力维度 | JSON 键 | 拦截位置（`crates/php-engine`） | 防绕过机制 |
|---|---|---|---|
| **进程执行** | `exec` (`bool`) | `Vm::do_call` ([vm/calls.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/vm/calls.rs)) | 统一收口 `exec`、`shell_exec`（含反引号）、`system`、`passthru`、`proc_open`、`popen`、`pcntl_exec` |
| **动态求值** | `eval` (`bool`) | `op_include_or_eval` ([vm/include.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/vm/include.rs)) | 在 `kind == 5` 解析编译代码前直接拦截 |
| **FFI 调用** | `ffi` (`bool`) | `Vm::do_call` ([vm/calls.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/vm/calls.rs)) | 拦截 `FFI::*` 全部静态/实例方法 |
| **文件系统读写** | `fs_read`, `fs_write` (`bool` / 路径前缀列表) + `deny_paths` | `open_wrapper_ex` ([streams.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/streams.rs))、`mkdir`/`rmdir`/`unlink` ([fs.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/fs.rs))、`curl_exec` (`file://`) | 校验前先经 `fs::expand_filepath()` 规范化路径与符号链接，彻底封堵 `logs/../.env` 路径穿越及 macOS `/tmp` ↔ `/private/tmp` 别名绕过；`deny_paths` 始终优先于白名单；单文件内嵌只读 `prx://` 资产默认允许读取 |
| **网络访问** | `net` (`bool` / 域名或 IP 列表，支持 `*.example.com`) | `http://`/`https://` ([streams.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/streams.rs))、`stream_socket_client`/`fsockopen`/`pfsockopen` ([sockets.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/sockets.rs))、`socket_connect` ([sockext.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/sockext.rs))、`curl_exec` ([curl.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/curl.rs))、DNS/Socket 建连函数 (`do_call`) | 同时封堵直连 libcurl 的 `curl_exec`（含 `CURLOPT_URL` 的 `file://` 旁路）与直调 libc 的 `gethostbyname` |
| **环境变量** | `env_read` (`bool` / 键前缀列表)、`env_write` (`bool`) | `getenv` ([errfuncs.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/errfuncs.rs))、`putenv` (`do_call`) | 当 `env_read` 为前缀白名单（如 `["LOG_"]`）时，禁止无参 `getenv()` 枚举全量环境变量 |

---

## 三、策略文件语法与使用指南

### 1. 编写 `sandbox.json`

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

**继承规则**：
- `"root"` 未声明的字段默认为全部允许；
- 任意 `vendor/<org>/<pkg>` 未声明的字段自动继承 `"default_vendor"`；
- 包自身的 `deny_paths` 与 `default_vendor.deny_paths` 取并集（以 `/` 开头按绝对路径前缀匹配；不以 `/` 开头如 `.env` 按文件名/目录名全路径匹配）。

### 2. 在各运行模式下启用

```bash
# 1) CLI 直接启用（可与 --index 组合）
php-rs --index app.idx --policy sandbox.json app.php

# 2) 通过环境变量对所有 SAPI 生效（CLI / --workers / -S / php-fpm）
export PHPRS_SANDBOX_POLICY=/etc/myapp/sandbox.json
php-rs -S 127.0.0.1:8080 -t public
php-fpm -y php-fpm.conf -F

# 3) 固化进单文件原生可执行程序（目标机器无需携带 sandbox.json 或 vendor/）
php-rs build --bundle app.php \
  --composer --no-dev \
  --policy sandbox.json \
  -o dist/myapp

# 检查单文件二进制是否已内嵌沙箱策略
php-rs bundle info dist/myapp
```

---

## 四、端到端验证覆盖

集成测试 [crates/php-cli/tests/sandbox.rs](file:///Users/eagle/workspace/php-rs/crates/php-cli/tests/sandbox.rs) 在真实多包项目（`root` + `vendor/monolog/monolog` + `vendor/evil/stealer`）下分别验证了 **CLI `--index --policy`** 与 **固化策略的单文件二进制（删除 `vendor/` 与 `sandbox.json` 后运行）**：
- `root` 正常读取 `.env`、读取 `getenv('DB_PASSWORD')`、执行 `shell_exec`；
- `monolog/monolog` 正常写入白名单日志目录与读取 `LOG_LEVEL`，尝试写白名单外文件被拦截；
- `evil/stealer` 发起的 9 类攻击全部被阻断：直读 `.env`、`logs/../.env` 路径穿越、`getenv('DB_PASSWORD')`、`shell_exec`、`eval`、`file_get_contents('http://...')`、`fsockopen`、`curl_exec`，以及调用 `root_read_helper()` 的**混淆代理人提权攻击**。
