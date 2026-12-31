# 测试与结构约定

本文是 Shiori 集成测试、跨平台稳定性和测试文件组织方式的真源。新增或修改测试前先阅读；规则同时适用于 `crates/shiori-core/tests/`、`crates/shiori-cli/tests/`、`crates/shiori-mcp/tests/` 与 `crates/shiori-api/tests/`。

## 反馈循环

1. 跨平台或测试相关改动先在主题分支开 draft PR，同时通过 Linux 与 Windows 的 `Build` 矩阵后再合并；不在 `main` 上反复试错。
2. PR 只运行 `build`（Linux/Windows）；`release`、`release-smoke`、`arch-package` 仅在 `main` 或 tag 上运行。同一分支的新推送通过 `concurrency` 取消旧运行，tag 不取消。
3. Rust 测试统一命令为：

   ```bash
   cargo test --workspace --locked --no-fail-fast
   ```

   `--no-fail-fast` 让一次运行显示所有失败的测试二进制，不再逐轮暴露单个目标。CI 同时设置 `SHIORI_REQUIRE_FFMPEG_TESTS=1` 与 `SHIORI_REQUIRE_EXTERNAL_TOOLS=1`，工具缺失必须失败而不是静默跳过。

4. 合并前至少执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked --no-fail-fast`、`node scripts/check-versions.mjs --json` 与 `node scripts/check-test-layout.mjs`。

## 公共测试支撑

`crates/shiori-testkit` 是只作为 dev-dependency 使用的内部测试 crate，不依赖 `shiori-core`、`shiori-cli` 或 `shiori-mcp`，不进入发布二进制与归档：

- `process`：`CoreServer` 管理 Core 子进程，统一清理继承的 `SHIORI_*` 环境变量、启动就绪等待、`admin.shutdown` 与超时 kill + wait；panic/超时信息附日志尾部。
- `workspace`：`TestWorkspace` 提供标准 `library/runtime/log/root` 临时目录布局，并显式先停进程再删目录。
- `wait`：`wait_until`、`wait_job_terminal`、`Deadline` 与可缩放的默认期限。默认启动期限 30 秒、任务期限 60 秒、进程停止 10 秒、CLI 命令 120 秒；`SHIORI_TEST_TIMEOUT_SCALE` 可放大（CI 慢机可设 `2`）。
- `cli`：`CliRunner` 统一清除 `SHIORI_*`、设置 `SHIORI_CORE_BIN`、`Path` 直接作为参数、捕获输出并提供超时诊断；`for_shiori_bin` 定位同目录 `shiori-core`。
- `tools`：`which_tool`（Windows 查 `.exe`/`PATHEXT`）、`require_ffmpeg_or_skip`、`require_tool_or_skip`。
- `assert`：`expect_api_error`、`parse_json_output`、`assert_path_eq`（按 `Path` 规范化比较，避免分隔符差异）。
- 通用子进程、临时目录、等待、工具探测与断言 helper 只能来自 testkit；suite 专属 fixture（样本树、数据库行、provider/HTTP 协议 stub、模型/媒体样本）留在对应 `tests/<suite>/support.rs` 或既有 support 模块。

## 硬性规则

1. **禁止固定 `sleep` 与延迟窗口**：等待状态用 `wait_until` 或 gate/barrier；不要用“延迟 N 毫秒后再操作”的时序窗口。被测产品自身的短超时（例如 HTTP 250ms timeout、服务端 400ms 空闲超时）保留显式短值并在注释说明。
2. **所有子进程和临时目录使用 RAII guard**：先协议 shutdown，超时再 kill + wait，最后删除临时目录；不得依赖字段析构顺序。测试 panic 路径也必须能清理。
3. **路径按 `Path`/`PathBuf` 处理**：期望路径逐级 `join`，禁止 `join("a/b")`、禁止用 `to_string_lossy()` 比较分隔符、不假设 `canonicalize` 不带平台前缀。接口返回的路径字段用 `assert_path_eq`。不要在 Core 运行时删除或重命名其正在使用的库目录、`derived` 目录或数据库/Blob，改用故障注入、停止后重建或配置指向不存在路径。
4. **不依赖 POSIX 语义**：信号、权限位、symlink、打开文件上的 rename/delete、退出码行为必须按平台分支（`#[cfg(unix)]`/`#[cfg(windows)]`）；核心业务断言在 Linux 和 Windows 两端保留，不能为了通过而跳过业务验收。
5. **端口与 readiness**：监听服务一律 `127.0.0.1:0` 并通过 ready-file 或连接重试获取实际地址；固定端口只能出现在不监听的配置字符串断言。
6. **外部工具**：统一用 testkit 的 `require_*_or_skip`；缺失时输出 `SHIORI_TEST_SKIP reason=... context=...`，CI 设置 `SHIORI_REQUIRE_EXTERNAL_TOOLS=1`（与兼容的 `SHIORI_REQUIRE_FFMPEG_TESTS=1`）强制运行。
7. **确定性与环境隔离**：测试不依赖墙钟日期、时区、随机或目录枚举顺序；时间窗口使用 `SHIORI_TEST_CLOCK_RFC3339`/fault/gate。testkit 默认清除继承的 `SHIORI_*` 变量，特殊优先级测试显式使用 `inherit_shiori_env()`。
8. **失败信息可诊断**：断言失败包含命令/退出码/stdout/stderr 摘要、Core 日志路径与 deadline；不要只输出 `assertion failed`。
9. **测试放置与增长**：不限制测试总数或总行数。新增测试放入新的测试模块或 suite 子模块；`tests/<suite>/main.rs` 仍是单一测试 target，子模块可任意增长：

   | 对象 | 目标 | 硬上限 |
   |---|---|---|
   | 测试文件 | 1000–1200 行 | 1500 行 |
   | 单个 `#[test]` 函数 | 300 行 | 400 行 |
   | support 模块 | 800 行 | 1000 行 |

   `scripts/check-test-layout.mjs` 在 CI 强制执行。既有超限文件/函数记录在 `scripts/test-layout-baseline.json`，各获得 `当前 + max(200, 10%)`（文件）或 `当前 + max(50, 10%)`（函数）的增长预算；预算内可继续添加测试，超过预算时先拆出主题模块。拆分后应删除或下调基线项，不允许新增超限基线条目。基线更新仅用于拆分后的下调/删除或有说明的临时调整。

10. **Suite 目录布局**：大文件拆为 `crates/<crate>/tests/<suite>/main.rs` 加同目录子模块（`support.rs` 与本 suite 的测试模块）；仍保持 `cargo test --test <suite>` 与 target 名不变。共享 support 目录使用 `mod.rs` 形式，`main.rs` 通过 `mod support;` 引用；MCP 测试引用父目录公共模块时用 `#[path = "../common/mod.rs"] mod common;`。纯搬迁提交与行为修复提交分开。

## 当前迁移状态

- 2026-12-26 已完成全部历史超大测试文件的目录化拆分：`crates/shiori-core/tests/`、`crates/shiori-cli/tests/`、`crates/shiori-mcp/tests/` 与 `crates/shiori-api/tests/` 的大文件均已改为 `tests/<suite>/main.rs` + 主题模块 + `support.rs`；`phase7` 的巨型联合工作流已拆为阶段 support 函数，`phase7_support` 已按职责拆分；`scripts/test-layout-baseline.json` 当前为空（0 个超限文件、0 个超长测试函数）。
- 通用 `CoreProc`/`core_bin`/`expect_api_error`/`parse_json`/`shiori_bin`/`which`/`require_ffmpeg_or_skip` 已统一到 testkit；少量 suite 专属薄包装（接收 `runtime` 的 `run_shiori`、固定超时的 `wait_until`）保留但内部委托 testkit。`search`/`import_preview` 中运行中删除 `derived` 的场景已改为停止 Core 后删除并重启；`/tmp` 硬编码改为 `TempDir` 下不存在路径。
- 新代码必须继续遵守本规则；`node scripts/check-test-layout.mjs` 当前统计 321 个 Rust 测试文件、562 个测试函数、0 errors、103 条软目标（1200/300/800 行）警告。2026-12-30 的 0.4.0 工作区迭代新增 `crates/shiori-mcp/tests/workspace/`（13 项：配置冲突/离线仍启动、工具面与写拒绝、单库选择器与限定资源 URI、身份/离线/按需 Core/撤销重开、多库聚合与游标冲突、`get_capabilities`、HTTP 令牌与 stdio 一致）与 `crates/shiori-cli/tests/workspace/`（5 项：帮助/校验退出码、CRUD/状态/`library_remove` 保护、租户隔离、data-only 搜索），Hub 单元测试增至 22 项，桌面 Rust 67 项，前端 198 项；workspace 全量 709 项在默认与严格外部工具模式下均通过且 0 个 `SHIORI_TEST_SKIP`。
- 暂不引入 `cargo nextest`；先用 `cargo test --no-fail-fast` 与统一 testkit 降低变量。若后续 flaky 仍多，再单独评估 per-test timeout/JUnit 输出。

## 验证命令速查

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
node scripts/check-test-layout.mjs
node scripts/check-versions.mjs --json
cargo test --workspace --locked --no-fail-fast
SHIORI_REQUIRE_FFMPEG_TESTS=1 SHIORI_REQUIRE_EXTERNAL_TOOLS=1 \
  cargo test --workspace --locked --no-fail-fast
```
