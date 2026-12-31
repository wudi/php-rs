# PHP 回归测试迁移至原生 Rust 单元测试

## 目标与当前进度

以 `221eaa002` 为盘点起点。日常编译与测试无需安装 PHP。系统命令、字体、原生库和可选服务仍按具体测试需要提供。PHP 8.5 只在迁移、主动兼容性审计和调整基线时使用。新用例直接写成独立的 Rust `#[test]`。

| 阶段 | 状态 | 验收条件 |
|---|---|---|
| P0 盘点和采集 | 1,724/1,724 已采集 | 1,724 个来源逐项有状态，记录稳定性、配置和缺失依赖 |
| P1 测试基础设施 | 已验证 | 内存脚本、请求隔离、按顺序捕获字节、诊断和退出码 |
| P2 试点 | 74/74 通过 | control_flow 34、operators 39、exit_float_status 1 共 74 项迁移并验证 |
| P3 语言和内建函数 | 已验证 | 逐领域转换，检查新旧覆盖关系 |
| P4 生命周期 | 已验证 | 对象、引用、GC、Fiber、Generator 在隔离和重复执行时一致 |
| P5 环境相关 | 默认 release 502 项通过 | 文件、网络、进程、Worker、缓存、FPM 场景保留副作用断言 |
| P6 扩展 | 已验证 138/138 | 必要扩展下采集，迁移 89 个 Ev PHPT，保留 INI 与前置条件 |
| P7 清理 | 完成 | 更新所有复用者后删除已替代的脚本、fixture 和过时入口 |
| P8 CI 与开发规范 | 已接入，本地验证通过 | 干净环境没有 PHP 仍运行相同的 Rust 回归，阻止回退 |

### 覆盖结论

以[逐项清单](rust-test-coverage.tsv)中的原始路径去重。默认构建验证 1,586 项，启用可选模块和服务后再验证 136 项，Linux 专用 Ev 两项单独验证，共 1,724 项。不同构建的通过数有重叠。清单只作审计，编译和测试均不读取它。

**SQL Server 基线已采集**。复用本机 Docker 的 `php-rs-mssql`（Azure SQL Edge 15.0.2000.1574，ARM64）及其 Microsoft ODBC Driver 17.7。在本机 Linux 参考容器中编译 SQLSRV、PDO_SQLSRV 5.13.3，启用断言的 PHP 8.5.14-dev 两次运行修正后的输入均输出 `LIVE OK` 加换行，退出码 0。原断言误写了两个资源名称和自增列声明类型。参考端实测分别是 `SQL Server Connection`、`SQL Server Statement`、`int identity`。另加普通同名列 `int` 对照。复验命令见 [SQL Server 指南](sqlsrv.md)。

## 如何运行

```sh
cargo test --locked -p php-engine --lib compat::
cargo test --locked -p php-cli --test compat --test workers -- --test-threads=1
tests/run.sh
```

前两条命令适合日常调试。最后一条在 release 下运行，包含依赖优化后栈帧大小的三项深递归测试。用例可以用完整 Rust 名称过滤，例如 `cargo test --locked -p php-engine --lib compat::control_flow::goto_backward`。可选模块对应 Cargo feature，服务端夹具和命令见 [tests/README.md](../tests/README.md)。请只在可删除的独立实例运行在线测试。

## 范围

| 开始时的来源 | 数量 | 处理方式 |
|---|---:|---|
| tests/cases 下的 PHP | 1,635 | 原生 Rust 回归，保持独立可过滤的测试名 |
| tests/cases/ev 下的 PHPT | 89 | 按段落迁移至功能开关控制的 Rust 测试 |
| 辅助 inc 文件 | 7 | 测试内嵌多文件内容 |
| php-engine 原生扩展脚本 | 1 | 直接内嵌 |
| php-analyzer 项目 fixture | 9 | 用 Rust 构造多文件项目 |
| tests/bench 下的 PHP | 160 | 保留性能工作负载，分离正确性断言 |
| Composer 运行时和生成脚本 | 12 | 产品及开发工具，保留 |

核心 1,724 项分布在 103 个领域。php_src_lang 和 oop 各 128 个 PHP 文件，functions 94、reflection 87、interpreter 和 arrays 各 74、streams 65、spl 61、intl 50、fileinfo 47。原先 workers 和 fpm_resources 调用外部 PHP，source_cache 和 extension_native 编译时引入 PHP 文件。这四处依赖已移除。

## 基线

本机 Darwin arm64，选用主工作区 `target/php-reference-8.5.14-dev/sapi/cli/php`，php-src 提交 `50207d1f5ad6c3e291ac413c86315190f30d8541`。PATH 中 Homebrew 8.5.12 用于交叉检查并提供构建动态扩展的开发头文件。以 `-n` 和原驱动要求的扩展、配置为准，合并 stdout 和 stderr，逐字节比较并独立检查进程退出码。基线来自参考 PHP。超时、信号终止、环境跳过、参考差异均需单独调查。

首次预检中，74 个试点在两次参考运行、Homebrew 和既有 release 上结果一致。54 个退出 0、19 个退出 255、1 个退出 15。23 个输出含绝对路径。普通基线中 341 个用例声明扩展，49 个因缺 redis 30、imap 5、mongodb 4、parallel 4、sqlsrv 2、yaml 2、pcov 1、xdebug 1 而无法直接采集。另需 Ev 参考扩展。通过扩展筛选不等于验证通过。

## Rust 测试设计

- 算法契约在 lexer、parser、compiler、VM 各自模块直接测试。语言行为放在 php-engine 的 `#[cfg(test)]` 模块 compat 下，按领域分组。真实进程边界使用 Rust 集成测试驱动仓库构建的 php-rs 或 php-fpm。
- 每个来源至少有一个独立入口。可拆分独立断言，保留依赖上下文、析构和回调先后关系的完整请求。共享输入可定义为 Rust 常量。
- 源码、配置、预期字节、退出码和必要的副作用均在 Rust 中可见。允许引入图片、证书等非脚本资产。禁止运行时读取旧脚本、include_str!/include_bytes! 引入脚本、改后缀、打包外部脚本数据、build.rs 生成、目录遍历式单测试或调用参考 PHP。一次性转换工具不参与构建或测试。
- 每次创建独立 RequestGuard 和 Vm，按普通主文件语义执行完整字节，提供稳定逻辑文件名，执行 shutdown 后收集结果。保留文件行号、换行、NUL 和输出交错顺序。直接命令和 stdin 模式只用于对应语义。
- 如 goto_backward 的输入为原始循环，预期为 `b"123\n"` 和 0。exit_float_status 必须同时断言浮点精度弃用诊断、行号 2 和退出码 15。pow 的预期末尾无换行。
- 只替换精确已知路径。时间、随机值、端口和 PID 优先固定输入，必要时检查具体字段及关系。禁止宽泛删除动态内容。构建身份和平台差异逐项复核。
- 仅文件行为本身需要时，在独立目录构造内嵌的文件并自动清理。真实 exec、信号、OOM、深递归使用有超时保护的进程隔离。外部服务单独配置，缺 PHP 不得静默跳过。
- 已知重叠特征包括 126 个 __FILE__/__DIR__、63 个 include/require 相关文件、42 个 PHP_BINARY、108 个外部调用特征、15 个 STDERR 和 8 个 __halt_compiler。按实际语义逐一核查。

## 迁移与复核

1. 盘点路径、摘要、依赖和消费者，在独立环境至少运行参考两次。原始记录留在本地临时目录，提交的进度清单只用于审计。
2. 以每批约 50 至 150 项为宜。核对原驱动与新测试，验证源码字节、输出、退出码和副作用。遇到真实差异保留参考结果并修复，无法采集时将原输入与待核准的契约一同保留在 Rust，并标明原因。
3. 删除前检查 source_cache_check.py、fpm_cache_check.py、generator_profile_check.py 和 Rust 消费者。保留 HTTP/FPM 缓存重入、Worker 状态隔离及独立数据库观察。更新进度。
4. 运行格式检查、三套 Clippy、release 构建、相关测试与适用的 WASI 检查。重构后在无 PHP 环境从干净 checkout 编译，验证测试数量和功能开关。CI 接入引擎的 Rust 测试。
5. 更新 AGENTS.md 与测试文档。上游 PHPT 和 PHP 版本校准保留为显式可选的审计工作流。默认测试以 cargo test 为入口。

## 验收清单

- [x] 所有来源都有 Rust 覆盖映射，扩展与外部服务前置条件明确。
- [x] 已采集的输入和基线随 Rust 源码提交，无旧用例读取和参考解释器调用。
- [x] 正常、异常、错误输出顺序和请求结束副作用均有断言。
- [x] 缓存、Worker、FPM 和分析器复用者完成迁移。
- [x] 新增用例规范和 CI 检查已接入，本机已在测试进程无法找到 PHP 时验证。
- [x] SQL Server 实机基线已采集。
- [x] GitHub 托管 CI 已接入。合并前核对候选提交的 Wasmtime 与浏览器检查。

## 执行记录

- 在独立临时目录以初始提交导出的脚本进行采集。首轮 1,581 个普通场景两次 PHP 输出及退出码相同，并与新构建的 release 一致。5 个涉及系统服务、系统日志、邮件或固定共享内存的场景单独核查。138 个需要额外参考扩展。
- P1 和 P2 的首次 debug 运行通过 76 项，包含 74 个原用例、交错输出与 shutdown、重复请求隔离。输出含 NUL 时也按字节比较。18 个试点输入同时供热缓存检查复用。
- 扩展编译限于本机独立目录。Ev 1.3.1 已在指定参考 CLI 加载。其余逐项记录在后续验证中。
- Worker 预期来自同一参考的两次独立运行。FPM 连接观察通过独立的 php-rs 进程查询服务器。分析器九个文件由 Rust 常量提供，单文件解析直接使用内存字节，跨文件索引和可选 LSP 基准按需构造临时项目。
- 引擎首轮 1,084 个来源和 2 个隔离测试通过，关闭默认功能时通过 920 项。分析器 546 项、原生扩展 18 项、Worker 与 FPM 7 项通过。进程测试改用共享管道以保留 stdout 的不可定位语义。
- 已在隔离目录构建 Ev 1.3.1、IMAP 1.0.3、MongoDB 2.1.0、parallel 1.2.16（同一 php-src 的 ZTS 构建）、PCOV 1.0.12、Redis 6.3.0（含 igbinary、msgpack、LZF、LZ4、Zstd）、SQLSRV 和 PDO_SQLSRV 5.13.3、Xdebug 3.5.3、YAML 2.3.0。Ev 的两项 Linux 专用基线在本机 Linux 容器采集。已启动独立 Redis 集群、哨兵、TLS 和 MongoDB 副本集进行验证。
- 对依赖环境的用例重新采集。ftok 对照 stat 的设备号、inode 和项目字节，realpath 缓存核对程序及全部上级目录，RedisArray 核对传入主机及顺序。共享内存按 PID 隔离，邮件以失败命令替代系统发送程序。EXIF 文件时间戳固定为采集值。
- 默认 CLI 首轮 499 项已通过。最小功能构建发现 13 项需要特定扩展或完整注册表，已补充条件。全功能引擎 1,086 项通过。单独串行运行 Redis 和 MongoDB 的 30 个真实服务场景通过，包含 29 项 Redis 和 1 项 MongoDB。
- 扩展差异按参考纠正。IMAP 的 NIL 触发弃用，SQLSRV 的 WarningsReturnAsErrors 返回布尔值，PDO 的 SQLSRV_CURSOR_BUFFERED 为整数 42。MongoDB 的 Binary、Regex 采用扩展的 jsonSerialize 输出，getTagSets 返回关联数组。SQL Server 实机核对结果见上文。
- [来源清单](rust-test-coverage.tsv) 与初始提交逐项核对，覆盖 1,724 个唯一入口。1,084 项放在 php-engine 单元测试，640 项放在 php-cli 进程测试。旧的 1,635 个 PHP、89 个 PHPT 和 7 个辅助脚本已移除。保留 40 个非脚本资产。可选的 HTTP 热缓存 914 次响应、FPM 热缓存 183 次响应与参考逐字节一致，FPM 正常退出。
- MongoDB 1.21.5 额外编译用于采集 2.1.0 已移除的 BSON 函数，含弃用提示。IMAP 以带 OpenSSL 的 UW c-client 和 Dovecot 2.4.1 测试，启用 CRAM-MD5、PLAIN、LOGIN，两次参考结果相同。实测包含 STARTTLS、IMAPS 和 POP3。
- 最小配置 322 个 CLI 测试通过。可选模块联合运行暴露 macOS 上 libmongoc 导出同名 gzread 影响 CRC 错误处理，已调整链接顺序。全功能测试通过，nm 确认 gzread 来自 libz。
- 提取后复核了两项空输出，inc_helper 仅赋值，spl_file_object_dtor_stream 的输出缓冲处理器返回空字符串。没有将 SKIP 文字作为测试通过的基线。九个分析器 fixture 同时通过独立 LSP 基准的覆盖检查。
- Linux 容器内的 PHP 8.5.14-dev 对网络错误码、Unix 套接字长度、系统账户、区域设置、readline、phpinfo 和注册表补采两次。Ev 两项 Linux 专用输入与本地已有的 Linux php-rs 镜像 v0.1.0-exp.5 逐字节相符。该核对未覆盖当前工作区的整个 Linux 构建。
- 默认 release 构建无警告，502 个 CLI 兼容用例和 4 个 Worker 测试通过。包括 mb_encoding_recursive_stack_limit、standard_8514_gh24605_var_export_stack_guard 和 serialize_depth。ZTS + parallel 中第一个普通对象的句柄为 2。四次交替 Worker 请求分别核对输出、错误流和状态。
- 测试进程 PATH 限定为系统目录，启动前确认找不到 php，同时 REF_PHP 指向不存在的位置。完整 php-engine 库测试 1,439 项通过，其中含 1,084 个迁移来源和 2 项测试机制检查，另有 1 项原有性能测量默认不运行。
- 无 PHP 的测试进程中，默认 CLI 499 项、最小配置 322 项、全功能离线 599 项通过。全功能下另有 32 个服务测试，显式串行运行 Redis 29 项、MongoDB 1 项、IMAP 1 项、SQL Server 1 项，32 项全部通过。Linux 容器离线编译当前工作区的 Rust 集成测试，在预装的 php-rs 镜像运行两个 Linux 专用 Ev 测试，2/2 通过。
- CI 检查禁止向原用例目录和 Rust 测试目录重新添加 PHP、PHPT 或 inc 脚本，检查 Rust 直接嵌入脚本和调用参考解释器的常见形式。CI 构建阶段运行引擎回归，Darwin 另跑优化 CLI 和 Worker 套件。三套工作区 Clippy 均在 `-D warnings` 下通过。
- 最终复验通过。无 PHP 的测试进程中，FPM 4 项全部通过，包含独立 MySQL 8.4 实例上的 40 轮请求连接数检查。全功能 Worker 4 项、分析器 473 项库测试与 73 项协议测试、原生扩展 18 项均通过。临时创建的服务夹具在验证后已销毁。
- `cargo fmt --all --check`、`git diff --check`、三种功能配置的工作区 Clippy、默认 release 构建、WASI SDK 27 的 `RUSTFLAGS=-Dwarnings scripts/build_wasi.sh` 均通过。验证使用当前工作区，移除旧 PHP 输入后重编译测试。没有在全新机器上复建工具链。
- SQL Server 在线用例通过。在隔离的测试进程中验证连接与语句类型、游标、事务回滚、多结果集、PDO 自增列及普通列。切换结果集、重建临时表并复用预处理语句后均未沿用错误的自增标志。SQL Server 仅在显式运行在线用例时需要，Rust 端使用 TDS，不加载 PHP 或 ODBC。全功能构建中，SQL Server 的 9 个引擎单元测试和 2 个兼容测试均通过。已将原有容器恢复到停止状态，未重建或移除。
- 首次远端 WASI 对照检查失败，排查发现两个 Python 入口仍依赖旧目录。将两项超时用例与 11 项对照用例改为复用 Rust 常量。使用本机 Linux 参考容器、Wasmtime 39.0.1、Node.js 24 和 PHP 8.5.14-dev 验证，冒烟测试和 11/11 项对照均通过。普通 Rust 测试无需运行导出器或安装 PHP。
