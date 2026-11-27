# Self-Contained Bundles (`.prx`) & Single-File Executables (`php-rs build --bundle`)

`php-rs` 支持将整个 PHP 应用（入口脚本、依赖库 AOT 预编译字节码、原生符号索引、静态资源文件、扩展白名单与默认 INI）打包成：
1. **单文件原生可执行程序**（`php-rs build --bundle entry.php -o myapp`）：类似 Bun/Deno `compile`，无需目标机器安装 PHP、无需携带源码目录或 `vendor/`，直接 `./myapp [args...]` 运行；
2. **独立 `.prx` 预编译归档**（`php-rs build --bundle entry.php --prx-only -o app.prx`）：仅含 ~1 MiB 级字节码与资源载荷，通过 `php-rs run app.prx [args...]` 执行，适合多微服务共用同一份 `php-rs` 运行时二进制。

本文档与 [docs/symbol-index.md](file:///Users/eagle/workspace/php-rs/docs/symbol-index.md) 互补：`.prx` 直接复用 `.phprs-idx` v2 作为其内嵌符号索引与 AOT 字节码引擎。

---

## 一、架构与二进制布局

### 1. 单文件可执行程序尾部追加布局（Trailer / Footer）

实现位于 [crates/php-engine/src/bundle.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/bundle.rs) 与 [crates/php-cli/src/bundle.rs](file:///Users/eagle/workspace/php-rs/crates/php-cli/src/bundle.rs)。为了免去重链接 ELF/Mach-O 的工具链依赖，单文件二进制采用**页对齐尾部追加 + 32 字节定长 Trailer** 方案：

```text
+----------------------------------------------------------------------+ 0x0000
| 原始 php-rs 运行时二进制 (Mach-O / ELF / PE)                          |
+----------------------------------------------------------------------+ 4 KiB 零填充对齐
| Embedded Bundle Payload (PHPRSBUN v1, offset = payload_offset)       |
|   BundleHeader (64 bytes, LE):                                       |
|     magic: [u8; 8] = "PHPRSBUN"  | version: u32 = 1 | flags: u32     |
|     manifest_{off,len}, entry_src_{off,len}                          |
|     index_{off,len}, assets_{off,len}, reserved: u64                 |
|     checksum: u64 (xxh3_64 覆盖 Header[0..56] + 全部 payload)        |
|   Section 1: Manifest (bincode)                                      |
|     - virtual_root ("prx://app")                                     |
|     - entry_rel_path + entry_precompiled (AOT CompiledEntry)         |
|     - entry_abi_hash (匹配 PHPRS_INDEX_ABI_HASH)                     |
|     - extensions (供 ExtensionRegistry::select_builtins 裁剪)         |
|     - ini_defaults                                                   |
|     - assets_toc: [(rel_path, off, len)]                             |
|   Section 2: Entrypoint 原始源码（AOT 不可用/ABI 变更时的回退源）       |
|   Section 3: 完整 .phprs-idx v2 镜像（共享同一 mmap 零拷贝挂载！）      |
|   Section 4: Static Assets Blob（配置、JSON、模板、非索引 PHP 文件）   |
+----------------------------------------------------------------------+ EOF - 32
| 固定 32 字节 Trailer (PRXFOOT1)                                       |
|   payload_offset: u64 | payload_len: u64 | checksum: u64             |
|   magic: [u8; 8] = "PRXFOOT1"                                        |
+----------------------------------------------------------------------+ EOF
```

### 2. 核心设计原理

#### (1) 共享 `Arc<Backing>` 零拷贝切片
`PrxBundle` 将可执行文件（或 `.prx`）以只读 `PROT_READ | MAP_PRIVATE` 方式 `mmap` 一次，底层持有 `Arc<Backing>`。挂载内嵌的 `.phprs-idx` v2 时直接调用 `SymbolIndex::from_backing_slice(backing, payload_start + index_off, index_len)`，**与主包共享同一内核内存映射，0 字节内存复制**，OS 按需缺页将真正执行到的字节码页拉入物理内存。

#### (2) 无构建机路径泄漏：虚拟根路径与只读 `prx://` 虚拟文件系统
- 构建期所有 AOT 预编译文件（含入口脚本与全部依赖类）均以 `prx://app/<rel_path>` 作为编译文件名传入，彻底杜绝构建机本地绝对路径（如 `/Users/ci/work/...`）泄漏进产物。
- 运行期 `__FILE__` 为 `prx://app/entry.php`，`__DIR__` 为 `prx://app`，因此业务代码里常见的 `__DIR__ . '/config/app.json'`、`require __DIR__ . '/extra.php'` 自动解析为 `prx://app/...`。
- 当且仅当 `vm.prx_bundle.is_some()` 时，引擎在以下 4 处拦截 `prx://`（**普通 `php -n` 模式完全不可见，`stream_get_wrappers()` 零污染**）：
  - [builtins/streams.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/streams.rs)：`open_wrapper_ex` 直接返回只读 `StreamData::Memory`（支持 `file_get_contents`、`fopen`/`fread`、`file()` 以及 `require`/`include`，无需开启 `allow_url_include`）；
  - [builtins/fs.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/builtins/fs.rs)：`stat_for`、`opendir` 与 `scandir_entries` 直接响应 `is_file`/`is_dir`/`file_exists`/`filesize`/`stat`/`scandir`；
  - [vm/include.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/vm/include.rs)：`url_stat_ok` 与 `load_indexed_file` 冷路径回退直接读取 bundle 内嵌源码（因此即使某个类文件含匿名类未能 AOT 预编译，构建器也会自动把它的原始字节打包进 fallback assets，保证 **100% 离线无源码运行**）。

#### (3) 先于 `clap` 的 32 字节自检测与 `$argv` 透传
在 [crates/php-cli/src/main.rs](file:///Users/eagle/workspace/php-rs/crates/php-cli/src/main.rs#L48-L55) 中，`php_cli::bundle::maybe_run_embedded()` 紧跟 `save_ps_args()`、**位于 `cli::parse()` 之前**：
- 普通 `php-rs` 启动时仅 `seek(EOF - 32)` 读 32 字节检查 `PRXFOOT1` 魔数，未命中立即返回 `None`（微秒级开销，零行为变化）。
- 打包后的独立程序 `./myapp` 命中 `PRXFOOT1` 后直接接管执行，**跳过 `php-rs` 自己的 `clap` 参数解析**，将用户传入的 `--help`、`-v`、`-f` 等所有参数原样交给 PHP 的 `$argv`。

#### (4) 运行期扩展白名单与编译期体积说明
- `--ext Core,standard,json,pcre` 在构建期与运行期均通过 `ExtensionRegistry::select_builtins` 校验与裁剪：
  - 构建期 `PrecompileContext::from_extensions(target_registry)` 按同一扩展集离线预编译，保证专用 opcode（如 `TypeCheck`/`Strlen`/`Count`）与运行期完全一致；
  - 运行期只注册白名单及其必需传递依赖的扩展（未启用的扩展如 `gd`/`curl`/`pdo_mysql` 不可见、`extension_loaded()` 返回 `false`，降低请求启动开销与攻击面）。
- **关于单文件二进制体积**：当前默认 `php-rs` 产物约为 `46.4 MiB`（全量 28 个扩展 + 内置 Composer + FPM/HTTP Server + 链接的外部 dylib），追加 3,050 个文件的 `.prx` 载荷（仅 `1.22 MiB`）后总大小约 `47.6 MiB`。若需要 **<10 MiB** 的极简独立可执行文件，可通过 `--runtime <path>` 指定基于 `php-engine` 细粒度 `ext-*` Cargo features 编译的轻量运行时二进制（无需重新修改打包格式）。

#### (5) macOS arm64 代码签名处理
在 macOS Apple Silicon 上，向拷贝的 Mach-O 二进制尾部追加字节会破坏原有 ad-hoc 签名并导致内核 `SIGKILL`。`php-rs build --bundle` 在 macOS 上写完 Trailer 后会自动执行 `codesign --force --sign - <output>`，生成的可执行文件立即可直接运行。

---

## 二、使用指南

### 1. 构建单文件原生可执行程序

```bash
# 打包 Composer 项目 + 静态配置目录 + 最小扩展白名单 + 固化 INI
php-rs build --bundle public/cli.php \
  --composer --no-dev \
  --root . \
  --asset config \
  --ext Core,standard,json,pcre,mbstring \
  -d memory_limit=256M \
  -o dist/myapp

# 将 dist/myapp 拷贝到任意空目录（无需 PHP 环境、无需源码、无需 vendor/），直接执行！
./dist/myapp --help -v --port=8080
```

### 2. 构建轻量独立 `.prx` 归档

当宿主机或容器已安装一份 `php-rs` 且需部署多个应用时，使用 `--prx-only`（或 `--prx`）只产出兆字节级的 `.prx` 归档：

```bash
# 构建独立 .prx（3,050 个预编译 PHP 文件仅 ~1.22 MiB）
php-rs build --bundle public/cli.php --prx-only --composer --root . -o dist/app.prx

# 通过 php-rs run 执行，后续参数原样进入 $argv
php-rs run dist/app.prx --help -v
```

### 3. 查看包信息

支持同时检查 `.prx` 归档与打包后的单文件可执行程序：

```bash
php-rs bundle info dist/myapp
php-rs bundle info dist/app.prx
```

### 4. `php-rs build` 选项速查

| 选项 | 说明 |
|---|---|
| `--bundle <entry.php>` | 指定入口脚本，产出单文件原生可执行程序 |
| `--prx <entry.php>` / `--prx-only` | 仅产出独立 `.prx` 预编译归档 |
| `-o, --output <path>` | 输出路径（默认按入口文件名推导） |
| `--root <dir>` | 项目根目录（默认入口文件所在目录），用于计算 `prx://app/<rel>` 相对路径 |
| `--scan <dir>` | 手动添加要扫描并预编译进内嵌 `.phprs-idx` 的源码目录（可重复） |
| `--composer` / `--no-dev` | 自动解析 `composer.json` 与 `vendor/composer/installed.json`（含 `autoload.files` 懒/急切分类） |
| `--asset <path>` | 嵌入静态文件或整个目录至 `prx://app/...`（可重复，支持 JSON/模板/非索引 PHP 脚本） |
| `--ext <a,b,c>` | 逗号分隔的内置扩展白名单（经 `ExtensionRegistry::select_builtins` 裁剪，自动补齐必需依赖与 `Core`） |
| `--policy <sandbox.json>` | 将包级能力安全沙箱策略固化进 `.prx` Manifest（详见 [docs/sandbox.md](file:///Users/eagle/workspace/php-rs/docs/sandbox.md)） |
| `-d, --ini <key=val>` | 固化默认 INI 配置进 Manifest（可重复） |
| `--eager <file>` | 显式标记启动期急切执行的纯副作用脚本（可重复） |
| `-j, --jobs <N>` | 并行 AOT 预编译线程数 |
| `--runtime <path>` | 指定用作底座的自定义 `php-rs` 可执行文件（默认复用当前 `current_exe()`） |
| `-q, --quiet` | 静默输出 |

---

## 三、实测数据（3,000 类 + 50 helper 文件，删光全部源码验证）

测试语料与 [docs/symbol-index.md](file:///Users/eagle/workspace/php-rs/docs/symbol-index.md) 完全一致：3,000 个 PSR-4 类 + 50 个 `autoload.files` helper（300 函数 + 100 常量），单次执行激活 60 个类文件 + 5 个函数 + 3 个常量。打包完成后**彻底删除 `src/`、`helpers/` 和入口 `.php` 源码**再执行压测，所有模式输出校验和完全一致（`106508`）：

| 模式 | 打包耗时 | 产物体积 | 冷启动中位数 | 实际加载文件数 | PHP 峰值内存 |
|---|---:|---:|---:|---:|---:|
| Composer `-o -a` (`ref php 8.5.14 -n`) | — | 3,050 个 `.php` + `vendor/` | 45.44 ms | 115 | 2,438 KiB |
| Composer `-o -a` (`php-rs -n`) | 69.0 ms | 3,050 个 `.php` + `vendor/` | 39.65 ms | 115 | 4,141 KiB |
| `.phprs-idx` v2 `--precompile` | 89.8 ms | `1.43 MiB` `.idx` + 入口 | 25.42 ms | 66 | 625 KiB |
| **Standalone `.prx`（`--ext`，零源码）** | **91.2 ms** | **`1.22 MiB` `.prx`** | **27.09 ms** | **66** | **618 KiB** |
| **Single-File Binary `./myapp`（`--ext`，零源码）** | **101.7 ms** | **`47.60 MiB`（载荷 `1.22 MiB`）** | **26.86 ms** | **66** | **618 KiB** |

- **打包速度**：3,050 个 PHP 文件完成扫描 + 多线程 AOT 预编译 + 序列化 + 4 KiB 对齐追加 + macOS `codesign` 总耗时仅 **~80~102 ms**。
- **冷启动表现**：删光全部源码后，单文件原生可执行程序冷启动比官方 `php 8.5.14 -n` + Composer `-o -a` 快 **1.69×**，PHP 峰值堆内存下降 **85%**（`4,141 KiB → 618 KiB`）。

---

## 四、已知边界与演进规划

1. **只读虚拟文件系统**：`prx://` 是只读内存视图，写入文件（日志、缓存、SQLite 数据库）应使用系统真实路径（如 `/tmp`、`sys_get_temp_dir()` 或相对当前工作目录路径）。
2. **动态库与运行时瘦身**：当前默认使用全功能 `php-rs` 作为单文件底座；后续拆出不含 Composer/FPM/Server 且按 `ext-*` feature 裁剪 `stubs_gen.rs` 的极简 `php-rs-runtime` 底座后，单文件体积可进一步压至 `<10 MiB`。
3. **跨平台构建**：配合 `--runtime <target-os-php-rs>`，可在 macOS/Linux 上交叉产出目标平台的单文件可执行程序（需保证目标运行时与构建器 `PHPRS_INDEX_ABI_HASH` 一致，否则运行期会自动回退到包内源码编译）。
