# Native Binary Symbol Index (`.phprs-idx` v2)

`php-rs` 内置了一套不依赖 Composer PHP 运行时机制的**原生二进制符号索引与 AOT 字节码自动加载方案**。它将类、接口、Trait、枚举、函数和常量的符号解析与加载直接下沉到 `php-engine` 运行时内部，通过只读 `mmap`、无锁进程级模板缓存和可选的 AOT 预编译字节码，彻底消除传统 Composer 自动加载的 PHP 栈帧、文件元数据风暴以及 `autoload.files` 急切加载开销。

---

## 一、设计动机：传统 Composer 自动加载的四笔“历史税”

| 痛点 | 传统 PHP + Composer 机制 | `.phprs-idx` v2 原生方案 |
|---|---|---|
| **用户态回调栈帧** | 每次类 miss 退出 VM → 调 `spl_autoload_register` → `ClassLoader::loadClass` → `findFile` → 隔离闭包 → `include`（每类 4~5 个 PHP 帧） | VM 内核在 `find_class`/`find_function`/`lookup_constant` 直接查只读 `mmap` 表，纯声明文件 **0 PHP 帧**完成注册 |
| **函数与常量无法按需加载** | PHP 无原生函数/常量 autoload，迫使 Composer 用 `autoload_files.php` 在每个请求启动时把全部 helper/polyfill 文件无条件 `require` 一遍 | 三张开放寻址表统一索引 **Class / Function / Constant**，helper 文件完全按需懒加载；仅纯副作用文件标记 `eager` |
| **每请求重复建表与磁盘 I/O** | `-o -a` 会在每个请求把数千条 `autoload_static.php` 字符串数组实例化到 PHP 堆；每次 `include` 还伴随 `stat`/`realpath`/`read` | 单文件只读 `mmap` 跨进程/线程共享，0 PHP 堆分配；热请求命中 `OnceLock` **0 次磁盘 syscall** |
| **冷启动重复解析编译** | 即使索引命中，新进程仍需逐个读取 `.php` 源码 → 词法分析 → LR(1) 语法分析 → AST 编译 | `--precompile` 将冻结字节码模板内嵌进 `.phprs-idx` v2，冷启动直接从 `mmap` 按需解码字节码，**0 `.php` 源码读取** |

---

## 二、架构与执行链路

```mermaid
flowchart TD
    A["VM 符号查找 miss<br/>find_class / find_function / lookup_constant"] --> B["栈上零分配规约 Key<br/>(Class/Func: ASCII 小写; Const: NS 小写 + 短名原样)"]
    B --> C["mmap 只读开放寻址表 O(1) 探测<br/>(xxh3_64 高 32 位 tag 先过滤，未命中不读 StringPool 页)"]
    C -- miss --> D["回退用户注册的 spl_autoload_register<br/>(保持 100% 兼容扩展性)"]
    C -- hit: FileId --> E["检查 Vm.index_file_state[FileId]<br/>(防重复加载与递归循环)"]
    E --> F{"OnceLock&lt;Arc&lt;CompiledEntry&gt;&gt;<br/>或内嵌 AOT 字节码可用?"}
    F -- "热命中 / AOT 命中" --> G["校验 Read 依赖 &amp; instantiate()<br/>(0 磁盘读 / 0 解析 / 0 编译)"]
    F -- "冷回退 (无 AOT 或 mtime 变化)" --> H["直接按规范路径 fs::read()<br/>parse + compile_for_index -> 写入 OnceLock"]
    G --> I{"ExecMode 分类执行"}
    H --> I
    I -- "PureHoisted" --> J["仅注入 hoisted 类/函数<br/>(0 PHP 栈帧)"]
    I -- "DeclOnly" --> K["Rust 直接分发 DeclareClass/Func/Const<br/>(0 PHP 栈帧)"]
    I -- "NeedsFrame" --> L["exec_isolated_file()<br/>(独立空作用域帧，不包装调用者局部变量)"]
```

---

## 三、核心设计原理

### 1. 二进制文件布局（`.phprs-idx` v2）

实现位于 [crates/php-engine/src/symbol_index.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/symbol_index.rs)。所有字段为小端定宽整型，分区 8 字节对齐，构建输出完全确定性（同输入产出字节完全一致）：

```text
+---------------------------------------------------------------+ 0x0000
| Header (112 bytes)                                            |
|   magic: [u8; 8] = "PHPRSIDX"  | version: u32 = 2             |
|   flags: u32 (AUTHORITATIVE | VERIFY_MTIME | PRECOMPILED)     |
|   root_off/len, file_count/files_off                          |
|   class_{count,cap,off} | func_{count,cap,off}                |
|   const_{count,cap,off} | eager_{count,off}                   |
|   strpool_{off,len} | precompiled_count                       |
|   abi_hash: u64 | templates_{off,len}                         |
|   checksum: u64 (xxh3_64 覆盖整个 Header[0..104] + Payload)   |
+---------------------------------------------------------------+ 0x0070
| FileTable: FileEntry[file_count] (32 bytes / 项，半条 Cache Line)|
|   path_off: u32, path_len: u16, flags: u16                    |
|   mtime_ns: u64, content_hash: u64                            |
|   tmpl_off: u32, tmpl_len: u32 (内嵌 AOT 模板切片位置)          |
+---------------------------------------------------------------+ 8B 对齐
| ClassHashTable: SymbolSlot[class_cap] (16 bytes / 项)         |
| FuncHashTable:  SymbolSlot[func_cap]  (16 bytes / 项)         |
| ConstHashTable: SymbolSlot[const_cap] (16 bytes / 项)         |
|   每个 SymbolSlot:                                             |
|     hash_tag: u32 ((xxh3_64 >> 32) | 1; 0 = 空槽)             |
|     name_off: u32, name_len: u16, kind_flags: u16             |
|     file_id:  u32                                             |
+---------------------------------------------------------------+ 8B 对齐
| EagerFiles: u32[eager_count] (纯副作用启动文件 ID 列表)         |
+---------------------------------------------------------------+ 8B 对齐
| StringPool: 规范化 root + 相对路径 + 规范化符号名原始字节       |
+---------------------------------------------------------------+ 8B 对齐
| TemplatesSection (可选): 连续拼接的 bincode 冻结 CompiledEntry |
+---------------------------------------------------------------+ EOF
```

**关键微架构设计**：
- **16B 槽位 + 32 位指纹过滤**：每条 64B CPU Cache Line 容纳 4 个 `SymbolSlot`。探测时先比对 `slot.hash_tag == tag && slot.name_len == key.len()`，**未命中时根本不触碰 `StringPool` 内存页**（碰撞概率 $2^{-32}$），负载因子控制在 $\le 0.55$。
- **零 `unsafe` 结构体强转**：除 Unix `libc::mmap`/`munmap` 外，全部表项按显式小端字节解码，杜绝未对齐访问 UB；打开索引时一次性校验 `checksum`、全部节边界、所有路径与模板切片范围。
- **跨进程共享页缓存**：`SymbolIndex::open()` 使用 `PROT_READ | MAP_PRIVATE` 映射，多进程/多 Worker 共享同一份只读 OS Page Cache。

### 2. PHP 大小写语义 100% 保真

- **Class / Interface / Trait / Enum / Function**：去掉前导 `\` 后进行 ASCII 小写化（运行期使用栈上 `[u8; 128]` 缓冲，零堆分配）。
- **Constant**：严格遵循 Zend `zend_register_constant` 规则——**命名空间前缀 ASCII 小写、常量短名保持大小写敏感**（`canonicalize_const_key`）。例如 `\APP\CONFIG\MAX_ITEMS` 会命中 `App\Config\MAX_ITEMS`，但 `\app\config\max_items` 不会误匹配。

### 3. 零 PHP 栈帧声明执行（`ExecMode`）

在 [compiled_cache.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/compiled_cache.rs) 中，编译器为每个冻结模板标注顶层 `main` 的执行形态：
- **`PureHoisted`**：所有声明已在编译期提升到 `hoisted_functions`/`hoisted_classes`，`main` 仅含隐式 `Return(1)` → 直接注册，**0 PHP 栈帧**。
- **`DeclOnly`**：`main` 仅包含 `DeclareClass` / `DeclareFunction` / `DeclareConst` 和末尾 `Return`（覆盖几乎所有带 `extends`/`implements`/`use trait`/`enum`/`const` 的类文件）→ 由 [vm/include.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/src/vm/include.rs) 的 `exec_decl_only()` 在 Rust 内直接分发，**0 PHP 栈帧**（并精确维护 `const_expr_loc` 以保持报错行号一致）。
- **`NeedsFrame`**：含条件声明（如 `if (!function_exists(...))`）、`define()` 或其他顶层语句 → 走轻量 `exec_isolated_file()`，仅绑定使用到的超全局 `auto_globals`，彻底省去常规 `include` 对调用者局部变量的 `attach_slots`/`unref_frame_vars` 引用包装。

### 4. 无锁进程级模板缓存与 AOT 预编译

- **无锁热路径**：`SymbolIndex` 持有 `Box<[OnceLock<Arc<CompiledEntry>>]>`（与 `FileId` 1:1 映射）。多线程 Worker 池 / `php -S` / `php-fpm` 并发请求时只需一次原子 Acquire 读，**无全局 `Mutex` 争抢，无全文件 `memcmp`**。
- **多线程离线 AOT 预编译（`PrecompileContext`）**：
  - 构建期从目标 `ExtensionRegistry` 快照内置函数与内置类集合（`Send + Sync`），在 `std::thread::scope` 下并行编译全部 PHP 文件。
  - 离线编译将 `ct_eval_const` 置为 `None`，使常量保持运行期 `FetchConstant`，完全不依赖构建机常量值或请求级字符串缓冲指针别名（`StringBuffer::Bound`）。
  - 含有匿名类、语法错误、编译警告或 `#!` shebang 的文件会自动跳过预编译，运行期无缝回退至源码编译。
- **兄弟子类 `DeclOnly` 读依赖松弛**：
  - 编译器在 `compile/class.rs` 中调用 `CompileEnv::class_exists` 仅用于决定早绑定提升（hoisting）或延迟 `DeclareClass`。
  - 对于 `ExecMode::DeclOnly && !template.has_hoisted()` 的文件（绝大多数单类 PSR-4 子类文件），不存在先于类声明执行的顶层语句，因此父类是否已提前加载不影响执行语义。松弛 `Read::Class(_, false)` 校验后，共享同一父类的兄弟子类（`ChildA`、`ChildB`…）无论以何种顺序加载都能 100% 命中 AOT 模板。
- **编译期 ABI 防漂移（`PHPRS_INDEX_ABI_HASH`）**：
  - [crates/php-engine/build.rs](file:///Users/eagle/workspace/php-rs/crates/php-engine/build.rs) 在编译期对 `opcode.rs`、`constexpr.rs`、`compile/template.rs`、`compiled_cache.rs`、`php-ast/{expr,stmt}.rs` 与目标平台计算 64 位 FNV-1a 指纹并写入 Header。
  - 若升级 `php-rs` 后运行旧版 `.phprs-idx`，引擎检测到 `abi_hash` 不匹配会自动忽略内嵌字节码段并透明回退到源码编译，符号表依然有效，绝不会崩溃或产生 UB。

### 5. 生态兼容与回退

- 索引加载过的每个文件都会记录其规范路径到 `Vm.included` / `Vm.included_order`，因此混用 `require_once` 或调用 `get_included_files()` 行为完全一致。
- 若某个符号不在索引中，引擎仍会回退执行用户通过 `spl_autoload_register()` 注册的加载器（如动态代理类、Mock 类）。

---

## 四、使用指南

### 1. 构建二进制符号索引

```bash
# 基础用法：扫描指定目录，生成索引（仅符号表，运行期按需编译并缓存）
php-rs index build src helpers --root . -o app.idx

# 推荐生产用法：自动读取 composer.json + vendor/composer/installed.json，
# 并多线程 AOT 预编译全部字节码内嵌进单个 .phprs-idx 文件
php-rs index build --composer --precompile --no-dev --root . -o app.idx

# 开发模式：开启 mtime 校验（文件修改后自动失效回退重编）
php-rs index build --composer --verify-mtime --root . -o app.idx

# 手动指定纯副作用引导文件（每次请求开始前自动执行）
php-rs index build src --eager bootstrap/init.php --root . -o app.idx
```

#### `php-rs index build` 选项说明

| 选项 | 说明 |
|---|---|
| `[dirs...]` | 要扫描的目录或 `.php` 文件路径（未指定且未传 `--composer` 时默认扫描 `--root`） |
| `-o, --output <file.idx>` | 输出索引文件路径（默认 `<root>/.phprs.idx`） |
| `--root <dir>` | 写入索引 Header 的规范化项目根目录 |
| `--precompile` | 启用并行 AOT 字节码预编译并内嵌至 `.phprs-idx` v2 |
| `-j, --jobs <N>` | `--precompile` 的并行编译线程数（默认为宿主机 CPU 核心数） |
| `--composer` | 自动解析 `composer.json` 与 `vendor/composer/installed.json` 的 `psr-4`/`psr-0`/`classmap`/`files`；其中导出符号的 `autoload.files` 按需懒加载，无导出符号的纯副作用文件自动标记为 `eager` |
| `--no-dev` | 配合 `--composer` 跳过 `autoload-dev` 与 dev 依赖包 |
| `--eager <file>` | 显式标记一个文件在每次请求开始前急切加载（可重复指定） |
| `--exclude <name>` | 排除指定目录/文件基名（默认已排除 `.git`、`node_modules` 及 `vendor/composer`） |
| `--verify-mtime` | 运行期每次加载前对比文件 `mtime`，源码变更时自动回退重新编译 |
| `-q, --quiet` | 静默构建，不打印摘要 |

### 2. 查看索引元数据

```bash
php-rs index info app.idx
```

示例输出：
```text
Index:         app.idx
Version:       2
Root:          /srv/my-app
Flags:         authoritative=true verify_mtime=false precompiled=true
Files:         3050
Classes:       3000
Functions:     300
Constants:     100
Eager files:   0
Precompiled:   3050/3050 (1086.7 KiB, abi_match=yes (0x...))
Size:          1503948 bytes (1468.7 KiB)
```

### 3. 在各运行模式下启用

业务入口脚本**无需** `require 'vendor/autoload.php'`，直接按类名、函数名、常量名使用即可：

```bash
# 1) 单次 CLI 执行（命令行参数）
php-rs --index app.idx public/cli.php

# 2) 通过环境变量全局启用（适用于脚本、容器镜像与所有 SAPI）
export PHPRS_SYMBOL_INDEX=/srv/my-app/app.idx
php-rs public/cli.php

# 3) 多 Worker 并发池（跨线程无锁共享 OnceLock 模板）
php-rs --index app.idx --workers 4 --run job1.php job2.php job3.php

# 4) 内置 HTTP 服务器
php-rs --index app.idx -S 127.0.0.1:8080 -t public

# 5) php-fpm（通过环境变量注入，进程启动时 mmap 一次并共享给全部 FPM worker）
PHPRS_SYMBOL_INDEX=/srv/my-app/app.idx php-fpm -y php-fpm.conf -F
```

### 4. 部署最佳实践

- **开发环境**：使用 `--verify-mtime`（不加 `--precompile` 或增量重建），修改代码后立即生效，无需重启服务。
- **生产容器 / Serverless**：在 Docker 构建阶段执行 `php-rs index build --composer --precompile --no-dev -o /app/.phprs.idx`，运行期设置 `ENV PHPRS_SYMBOL_INDEX=/app/.phprs.idx`。对于 100% 预编译命中的纯类/函数库，运行期甚至**不会对源码目录发起一次 `open()`/`read()`**。
- **渐进迁移**：若老项目入口仍保留 `require 'vendor/autoload.php'` 或依赖自定义 `spl_autoload_register`，可先在无需改动业务代码的前提下验证符号索引；当确认全部符号由 `.phprs-idx` 覆盖后，再移除 `require 'vendor/autoload.php'` 释放全部启动与内存红利。

---

## 五、实测基准数据

测试语料：自动生成 **3,000 个 PSR-4 类**（30 个命名空间，含 Interface / Trait / 抽象基类 / 子类 3 层继承链）+ **50 个 helper 文件**（300 个条件函数 + 100 个常量，声明在 `composer.json` 的 `autoload.files`）。单次请求激活 60 个类文件 + 5 个函数 + 3 个常量，验证所有模式输出结果字节完全一致（`106508`）。

- 索引构建（3,050 文件）：
  - 仅索引模式：`382.0 KiB`，构建耗时 **45.7 ms**
  - `--composer --precompile` AOT 模式：`3050/3050` 文件全部预编译，总大小 **1,468.7 KiB（1.43 MiB）**，并行构建耗时 **61.5 ms**（端到端 CLI 82.1 ms）

| 模式 | 构建耗时 | 冷启动 CLI 中位数 | 4 Worker × 200 请求 | 吞吐（QPS） | 实际加载文件数 | PHP 峰值内存 |
|---|---:|---:|---:|---:|---:|---:|
| Composer `-o -a` (`ref php 8.5.14 -n`) | — | 41.00 ms | — | — | 115 | 2,438 KiB |
| Composer `-o -a` (`php-rs -n`) | 68.1 ms | 37.50 ms | 855.4 ms | 233.8 | 115 | 4,141 KiB |
| Composer PSR-4 (`php-rs -n`) | 950.7 ms | 30.38 ms | 569.2 ms | 351.4 | 115 | 1,183 KiB |
| **`.phprs-idx` v2（仅符号索引）** | **65.8 ms** | **24.12 ms** | **127.0 ms** | **1,574.6** | **66** | **649 KiB** |
| **`.phprs-idx` v2 `--precompile`（AOT 字节码）** | **82.1 ms** | **22.43 ms** | **120.4 ms** | **1,660.8** | **66** | **625 KiB** |

**关键结论**：
1. **热池吞吐提升 7.10×**（对比 Composer `-o -a` 的 233.8 QPS 达到 **1,660.8 QPS**，平均 **0.60 ms/req**）；对比 PSR-4 提升 **4.73×**。
2. **冷启动超越官方 PHP 8.5.14 达 1.83×**（22.43 ms vs 41.00 ms），且其中约 19~20 ms 为进程动态库加载与扩展表注册基线，66 个文件的实际加载与执行仅耗时 **~2~3 ms**。
3. **峰值 PHP 堆内存降低 85%**（4,141 KiB → **625 KiB**），加载文件数从 115 降至 **66**。
4. **零源码运行已验证**：删除全部 `src/` 与 `helpers/` 目录后，仅凭 `app_aot.idx` + 入口脚本即可完整跑通并输出完全一致的结果（详见集成测试 [crates/php-cli/tests/symbol_index.rs](file:///Users/eagle/workspace/php-rs/crates/php-cli/tests/symbol_index.rs)）。

---

## 六、后续演进方向

基于 `.phprs-idx` v2 的冻结模板与符号索引地基，已继续演进出：
1. **单文件自包含可执行程序（`php-rs build --bundle`）**：**已实现**，详见 [docs/bundle.md](file:///Users/eagle/workspace/php-rs/docs/bundle.md)——将 AOT 入口脚本 + 静态资产 + `.phprs-idx` v2 零拷贝封装为独立 `.prx` 归档或单文件原生可执行程序，配合 `ExtensionRegistry::select_builtins` 与 `prx://` 只读虚拟文件系统实现零源码分发。
2. **包级能力安全沙箱（`--policy`）**：**已实现**，详见 [docs/sandbox.md](file:///Users/eagle/workspace/php-rs/docs/sandbox.md)——按 `root` / `vendor/<org>/<pkg>` 与全调用栈交集强制校验 `exec`/`eval`/`ffi`/`net`/`fs`/`env` 权限，并支持固化进 `.prx` 单文件可执行程序。
3. **包级符号隔离（多版本共存）、预链接类元数据快照与 Cranelift 渐进式 JIT**：进一步支持同进程多版本同名类无痛共存、消除每请求 `link_class()` 与数值热循环开销。
