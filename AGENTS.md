# AGENTS.md

Shiori 是面向 AI 的本地资产库：Core 持有唯一权威，AI 通过 MCP 操作，人类通过 UI 观察、授权与例外处理。Rust + Tauri 2，目标平台 Linux/Windows。

通用工程约定遵循全局 `AGENTS.md`；本文件只列项目事实、红线与索引。安全、凭证、危险命令、完成定义遵循全局，不可放宽。

## 项目细则声明

- 基准分支：`main`。目标平台：Linux、Windows（CI 原生 runner）。
- 契约真源：`docs/contracts/core-api.md`、`docs/contracts/mcp.md`；错误码与 job id 以契约为准。
- 文档索引：`docs/DESIGN.md`（设计基准）、`docs/IMPLEMENTATION.md`（交付范围/验收）、`docs/testing.md`（测试与 CI 真源）、`docs/handbook/04-acceptance.md`（验收记录与未验证项）。
- 依赖权威：`Cargo.toml`/`Cargo.lock`、`apps/desktop/package.json`/`pnpm-lock.yaml`；Tauri Rust crate 与 `@tauri-apps/api`、`@tauri-apps/cli` 同 major/minor。
- 检查命令：`node scripts/check-test-layout.mjs`、`node scripts/check-versions.mjs --json`。
- 临时目录：`.scratch/` 已由 `.gitignore` 忽略。
- 注释：遵循全局；长设计留 `docs/`，代码留摘要 + 章节指向。

## 仓库结构

```text
crates/
  shiori-api/      Core API 契约类型、协议信封与客户端（不依赖 Core）
  shiori-core/     Core 库、shiori-core 常驻进程、独立只读检索 shiori-search
  shiori-cli/      CLI shiori
  shiori-hub/      多库协调器与工作区控制层（不依赖 Core，不打开库数据库/Blob）
  shiori-mcp/      MCP 适配器（stdio 与鉴权回环 HTTP）
  shiori-testkit/  仅测试 dev-dependency（不依赖 core/cli/mcp，不进产品二进制）
apps/desktop/      Vue 3 + TypeScript + Tauri 2
packaging/ scripts/ docs/
```

- `shiori-api` 只放协议/DTO/传输；CLI、MCP、Tauri 只经它调 Core。
- Tauri crate 不依赖任何 Core crate；桌面只调 Core API、维护视图状态。
- README/AGENTS 只描述实际存在的目录与命令；规划内容写入实现计划。

## 架构红线

- **Core 唯一权威**：只有 Core 写权威状态；适配器、UI、Worker、Hub 不直接打开权威数据库、不写 Blob 或权威索引。
- **命令是唯一写入方式**：查询不改权威状态；元数据、审计、outbox 同事务；长任务异步返回 job id；并发写用 `expected_version`/`expected_metadata_revision`/幂等键，冲突返回当前状态。
- **契约先改**：改行为/数据模型/权限/MCP 工具面，先改设计书与契约，再改实现、测试、设计摘要；增删工具或改参数/错误语义前先更新设计书和契约。
- **工具面固定**：当前 21 个（档位 13/15/21）；工作区模式只暴露/允许 13 个只读工具，写工具以 `capability_required`/`workspace_read_only` 拒绝。
- **MCP 边界**：只提供任务级工具，不提供 shell、SQL、任意文件路径或管理员能力；每次调用在 Core 校验档位/范围/资源状态/字段策略；`tools/list` 过滤只影响上下文。
- **导入/导出**：导入只接受受控上传会话或白名单根目录；导出只发布到库与运行时目录之外的绝对目标，拒绝符号链接、越界与覆盖，全有或全无原子发布。
- **审批**：超授权或超阈值操作经人工审批；AI 不能批准；审批绑定主体、参数、目标、预览摘要与有效期，执行前复核并一次性消耗。
- **多租户与远程**：每租户专属库/Core/运行时/备份，禁止跨租户共享库目录/Blob/Core；Core 不内置 TLS，跨主机须置于 TLS 终止代理或受保护隧道之后；非环回 Core 监听需 `SHIORI_ALLOW_REMOTE_BIND=1`，非环回 Hub 直连需 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`。
- **工作区不是安全 ACL**：`shiori-hub` 工作区只是本地 allowlist 与默认库；不保存权威内容/元数据/权限/审计，不保存令牌值。
- **备份/恢复**：恢复只写全新目标库路径、保留库 ID 与权威内容、撤销旧会话、清派生数据、把未完成任务/交付标为失败；启动先备份后单事务向前迁移，高于支持的 schema 退出码 `4`。
- **不可信输入**：资产内容与模型输出不作为指令、权限或工具调用执行；预览/解析限制尺寸与解压，SVG/HTML/PDF 隔离渲染不执行脚本。
- **测试真实性**：涉及权限、持久化、并发、幂等的集成/端到端测试用真实临时存储与真实接口，不用 mock 替代存储与权限；外部工具测试缺失时按约定跳过或失败，不静默通过。

## 常用命令

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
node scripts/check-test-layout.mjs
cargo test --workspace --locked --no-fail-fast

pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
cargo test -p shiori-desktop --locked
pnpm --dir apps/desktop tauri build --debug --no-bundle

node scripts/check-versions.mjs --json
node scripts/package-release.mjs
node scripts/release-smoke.mjs
```

测试与 CI 约定以 `docs/testing.md` 为真源。新增测试须通过测试布局检查；跨平台改动须同时过 Linux/Windows `build`；未执行项不得标记为已验证。

## 当前状态

应用版本 0.4.0；库 schema v23；MCP 工具面 21/13/15/21（工作区只读 13）。本地验证计数以 `docs/handbook/04-acceptance.md` 与实际运行为准。历史阶段记录、验收证据、未验证项与已知限制统一见该文档。

## Git 约定

- 默认分支 `main`；开始修改前从 `main` 新建主题分支，除非用户另有要求。
- 改动前确认 `git status`，不覆盖未提交改动；不自动 push、不改写历史。
- 按逻辑单元提交，提交信息说明改了什么、为什么；不混入无关格式改动。
- 跨分支同步共享改动按全局规则合并源码、文档、锁文件与配置；合并后在目标版本重新生成锁文件并重新构建验证。
- 完成后用简短表格列出修改文件、验证命令和结果。