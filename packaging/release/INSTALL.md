# Shiori 0.4.0 预发布版安装与使用说明

本文对应 Shiori 0.4.0 预发布版（0.4.0 测试版；完整版阶段 0.1–3.3 与 4.1–4.3、5.1–5.3、6.1–6.3、7 已完成本地开发与自动验收，并完成 0.3.0 独立复验、2026-12-26 的 0.3.1 优化迭代与 2026-12-30 的 0.4.0 多库工作区与控制层本地验收；0.3.0 加入导入帧结构检测/草稿预演优化与桌面素材库缩略图/详情弹窗播放改版；0.3.1 优化 MCP `_meta` 传输兼容、worker 对账/检索快照/预览读取性能与桌面缩略图懒加载，并补充预览缩略图 `max_size`、`category` 过滤/显式 facet、集合结果 `name`、内联预览返回/省略计数与 `frame_selector = representative`；0.4.0 增加 Hub 状态 schema v2 库级工作区、CLI `shiori workspace`、工作区只读 MCP（13 只读工具、多库 `search_assets`、限定资源 URI、独立 HTTP Bearer）与桌面工作区/Hub 库注册/多 Core 监督控制台、偏好 v2 与工作区只读连接向导；`category` 词法索引延后为独立里程碑；完整版/0.4.0 release profile 工件尚未重建，应用版本与契约版本以 `RELEASE.json` 为准）。Shiori 是面向 AI 的本地资产库：`shiori-core` 常驻进程持有唯一权威状态，`shiori` 是管理/脚本 CLI（内置多库协调器与工作区控制层 `shiori-hub` 库），`shiori-mcp` 是独立 MCP 适配器（21 个工具、档位 13/15/21；工作区模式固定只读 13 个），`shiori-search` 是可选独立只读检索服务，`shiori-desktop` 是 Tauri 2 桌面界面。Core、CLI、MCP 与只读检索服务不依赖 UI 运行。

> **0.4.0 兼容性说明**：不改变库 schema（v23）、Core API 方法/语义与 MCP 工具面（21 个、档位 13/15/21）；Hub 状态 `hub.json` 升级为 schema v2（新增 `workspaces`，v1 状态/备份由新版兼容迁移，旧版 Hub 拒绝 v2 而不静默丢字段）。单库 MCP/CLI/桌面行为、输出、ready-file 与令牌语义保持不变；工作区模式为增量只读能力（固定 13 个只读工具、`library`/`libraries` 可选参数、工作区资源 URI 限定形式、独立进程级 HTTP Bearer）。工作区是库级 allowlist 与默认库（不是第二权威或安全 ACL），工作区 MCP/桌面默认 Hub 租户 `default`，仅本地 data 端点（远程 TCP 返回 `data_only_unsupported` 且不自动启动）。
>
> **0.3.1 兼容性说明**：`tools/call`/`resources/read` 接受并忽略可选 `_meta`、预览 `max_size`（16–2048）、`frame_selector = representative`、`category` 精确过滤/显式 facet、集合结果 `name` 与 `inline_preview_returned`/`inline_preview_omitted` 为可选参数或向后兼容扩展；预览缩略图为读取时派生确定性变体，不改变预览清单、`preview_id` 或完整缓存 PNG。

> 平台验证状态以仓库 `docs/handbook/04-acceptance.md` 的验收记录为准；本文说明安装与操作方式，不替代发布验收记录。

## 1. 发布工件

Linux 与 Windows 原生工件按以下名称生成：

| 平台 | 归档 | 附加工件 |
|---|---|---|
| Linux x64 | `shiori-<version>-linux-x64.tar.gz` | 同名 `.sha256`；归档内含 `shiori.desktop` 与 hicolor 图标 |
| Windows x64 | `shiori-<version>-windows-x64.zip` | 同名 `.sha256`；可执行文件带 `.exe` |
| Arch Linux x86_64 | `shiori-asset-library-<pkgver>-<pkgrel>-x86_64.pkg.tar.zst` | 可作为 `pacman -U` 输入 |

`tar.gz`/`zip` 解压后顶层包含：

- `shiori-core`、`shiori`、`shiori-mcp`、`shiori-search`、`shiori-desktop`（Windows 为 `.exe`）
- `INSTALL.md`：本文件
- `RELEASE.json`：应用版本、源码提交、契约版本、库 schema 版本、工具面（当前 21 个、档位 13/15/21）、工件哈希、升级说明与已验证模型组合
- `SHA256SUMS`：归档内除自身外所有文件（含 `RELEASE.json`）的 SHA-256，格式为 `<hash>  <相对路径>`
- Linux 额外包含 `share/applications/shiori.desktop` 与 `share/icons/hicolor/*/apps/shiori.png`

`RELEASE.json` 的 `artifacts` 只列出可执行文件、说明与桌面资源；`RELEASE.json` 自身与 `SHA256SUMS` 不列入 `artifacts`，归档整体哈希由旁边的 `.sha256` 文件记录。多库协调器 `shiori-hub` 是链接进 `shiori` CLI 的库，不单独发布为可执行文件；多库状态保存在用户的 Hub 状态目录（`SHIORI_HUB_DIR` 或平台默认如 `~/.local/state/shiori-hub`）。

### 校验

Linux（在归档所在目录）：

```bash
sha256sum -c shiori-<version>-linux-x64.tar.gz.sha256
mkdir shiori && tar -xzf shiori-<version>-linux-x64.tar.gz -C shiori
(cd shiori && sha256sum -c SHA256SUMS)
```

Windows PowerShell（在归档所在目录）：

```powershell
$archive = "shiori-<version>-windows-x64.zip"
$expected = (Get-Content "$archive.sha256").Split(" ")[0]
(Get-FileHash $archive -Algorithm SHA256).Hash.ToLower() -eq $expected
Expand-Archive $archive -DestinationPath .\shiori
```

Arch 包可用 `pacman -U` 安装；如需手动核对，使用发布时生成的 SHA-256 记录。

## 2. 运行依赖

### Linux

- Core / CLI / MCP：主流 x86_64 glibc 发行版（含 `glibc`、`gcc-libs`；SQLite 已随二进制内置）。不需要 systemd、桌面会话或 GUI 库即可运行。
- 桌面端 `shiori-desktop`（Tauri 2 / WebKitGTK）：`gtk3`、`gdk-pixbuf2`、`cairo`、`glib2`、`dbus`、`libsoup3`、`webkit2gtk-4.1`、`librsvg`（图标/资源显示）。Debian/Ubuntu 可安装 `libwebkit2gtk-4.1-0 libgtk-3-0 librsvg2-2`；Arch/CachyOS 使用 `webkit2gtk-4.1 gtk3 librsvg`。缺少这些库时仍可使用 Core、CLI 与 MCP，只是无法启动桌面窗口。
- 仅校验/解包 `tar.gz` 需要常规 `tar`/`gzip`。

### Windows

- Core / CLI / MCP：Windows 10/11 x64；无需额外运行库。
- 桌面端 `shiori-desktop.exe`：需要 Microsoft Edge WebView2 Runtime（Windows 10/11 通常已预装；缺少时从 Microsoft 官网安装 Evergreen Runtime）。

### 挂载与权限

- 库目录、运行时目录和导入根应位于本地磁盘/用户可写位置；导入根必须显式授权。
- Core 独占库锁；同一库不能同时运行两个 Core 实例（第二个实例退出码 `3`）。
- 运行时目录含 `admin.token`、`admin.sock`/`admin.pipe` 与 data 通道端点，应保持仅当前用户可读写（Linux 权限 `0700`）。不要把运行时目录或 token 提交到仓库，也不要写入日志。

## 3. 解压与放置

### Linux（tar.gz）

```bash
# 建议放在用户目录，保留可执行位
mkdir -p "$HOME/.local/opt/shiori"
tar -xzf shiori-<version>-linux-x64.tar.gz -C "$HOME/.local/opt/shiori"
export PATH="$HOME/.local/opt/shiori:$PATH"

# 可选：安装桌面入口与图标到用户目录
mkdir -p "$HOME/.local/share/applications"
cp "$HOME/.local/opt/shiori/share/applications/shiori.desktop" "$HOME/.local/share/applications/"
for size in 32x32 128x128 256x256 512x512; do
  mkdir -p "$HOME/.local/share/icons/hicolor/$size/apps"
  cp "$HOME/.local/opt/shiori/share/icons/hicolor/$size/apps/shiori.png" \
     "$HOME/.local/share/icons/hicolor/$size/apps/"
done
```

也可以解压到任意目录后通过绝对路径调用。`shiori` 启动 Core 时默认查找同目录的 `shiori-core`，也可用 `SHIORI_CORE_BIN` 指定。

### Windows（zip）

```powershell
Expand-Archive .\shiori-<version>-windows-x64.zip -DestinationPath "$env:LOCALAPPDATA\Programs\Shiori"
# 当前 PowerShell 会话临时加入 PATH；长期使用可写入用户 PATH
$env:PATH = "$env:LOCALAPPDATA\Programs\Shiori;$env:PATH"
```

之后可直接运行 `shiori.exe`、`shiori-core.exe`、`shiori-mcp.exe`、`shiori-search.exe`、`shiori-desktop.exe`，或使用完整路径。`shiori.exe` 默认使用同目录的 `shiori-core.exe`，也可用 `SHIORI_CORE_BIN` 覆盖。

### Arch Linux / CachyOS（pacman 包）

```bash
sudo pacman -U shiori-asset-library-<pkgver>-<pkgrel>-x86_64.pkg.tar.zst
```

包内文件位于 `/usr/bin/shiori-{core,desktop}`、`/usr/bin/shiori`、`/usr/bin/shiori-mcp`、`/usr/bin/shiori-search`、`/usr/share/applications/shiori.desktop` 与 `/usr/share/icons/hicolor/*/apps/shiori.png`。依赖清单见 `PKGBUILD`。Arch 包名为 `shiori-asset-library` 以避免与 AUR 的同名书签管理器 `shiori` 冲突（应用名和二进制名不变）；若曾安装旧 Arch 包 `shiori`，先执行 `sudo pacman -Rns shiori` 再安装。卸载：`sudo pacman -Rns shiori-asset-library`。

### 发布方校验（仓库源码脚本）

发布方或 CI 可在解包/解压后再次校验归档与归档内清单（Node 24，无外部 tar/zip 依赖）：

```bash
node scripts/package-release.mjs --verify <归档或含唯一归档的目录>
node scripts/package-release.mjs --verify <归档> --extract-dir <空目录>
node scripts/release-smoke.mjs --bin-dir <解压后的顶层目录> --platform linux
node scripts/release-smoke.mjs --bin-dir <解压后的顶层目录> --platform windows
```

`release-smoke.mjs` 会在临时库上启动独立 Core，生成合成 PNG、导入、执行首个搜索与 `asset get`，再启动 stdio MCP（只读会话应为 13 个工具并命中搜索）和回环 HTTP MCP（错误 Host 返回 403，initialize/tools/list/search_assets 通过）。正式发布不应使用 `--skip-http`。

## 4. 快速开始：启动 Core、导入与首次选材

以下以 Linux 桌面会话为例；Windows 将 `shiori` 换成 `shiori.exe`，路径改为 Windows 路径即可。桌面端、CLI 与库目录模式的 MCP 默认共享同一运行时目录（Linux：`$XDG_RUNTIME_DIR/shiori`，未设置时若 `/run/user/<uid>` 存在则使用其下 `shiori`，否则 `/tmp/shiori-<uid>`；Windows：`%LOCALAPPDATA%\Shiori\runtime`）；MCP 客户端只需配置素材库目录 `<LIBRARY>`（`SHIORI_LIBRARY_DIR` / `--library`），由适配器自动解析运行时目录并启动或复用 Core（见 §5）。若你显式使用自定义运行时目录（`--runtime-dir` 或 `SHIORI_RUNTIME_DIR`），MCP 配置也必须提供相同的运行时覆盖才能复用该 Core：

```bash
# Linux 桌面会话的默认运行时目录（与桌面端/MCP 一致；Windows 使用 %LOCALAPPDATA%\Shiori\runtime）
if [ -n "${XDG_RUNTIME_DIR:-}" ]; then
  export RUNTIME="$XDG_RUNTIME_DIR/shiori"
elif [ -d "/run/user/$(id -u)" ]; then
  export RUNTIME="/run/user/$(id -u)/shiori"
else
  export RUNTIME="/tmp/shiori-$(id -u)"
fi
export LIBRARY="$HOME/Shiori/library"

# 启动独立 Core（默认后台运行；--foreground 仅用于调试）
shiori --runtime-dir "$RUNTIME" core start --library "$LIBRARY" --json
shiori --runtime-dir "$RUNTIME" core status
```

`core start --json` 返回 `started: true`、`pid`、`server`（含 `library_id`、`library_schema_version`、`server_version` 等）、`runtime_dir` 与 `library_path`。停止 Core：

```bash
shiori --runtime-dir "$RUNTIME" core stop
```

### 准备样本与导入清单

准备一个只包含 PNG 的目录（例如 `$HOME/Shiori/import-root`），编写清单 `manifest.json`：

```json
{
  "items": [
    {
      "source": "hero/burst.png",
      "metadata": {
        "title": "向上爆发",
        "description": "灰白色向上展开的特效序列",
        "tags": ["向上爆发", "灰白"]
      },
      "frame_structure": { "mode": "single" }
    }
  ]
}
```

`frame_structure` 支持 `single`（静态图）、`grid`、`explicit`、`files`；规则网格与序列字段见 Core API 契约 §8.8/§9.1。

```bash
# 授权导入根
ROOT_ID=$(shiori --runtime-dir "$RUNTIME" --json import-root add "$HOME/Shiori/import-root" --label "samples" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).root.root_id))')

# 预演（校验、草稿预览，不创建资产）
shiori --runtime-dir "$RUNTIME" --json import plan --root-id "$ROOT_ID" --manifest manifest.json

# 提交并等待异步导入任务终态
shiori --runtime-dir "$RUNTIME" --json import commit --draft-id <DRAFT_ID> --wait
```

### 检索、读取与预览

```bash
shiori --runtime-dir "$RUNTIME" --json search "向上爆发" --limit 5
shiori --runtime-dir "$RUNTIME" --json asset get --asset-id <ASSET_ID>
shiori --runtime-dir "$RUNTIME" --json preview get --asset-id <ASSET_ID> --kind contact_sheet
shiori --runtime-dir "$RUNTIME" --json job list
```

`search` 返回稳定 `asset_id`/`version_id`、命中理由、检索覆盖与预览引用；默认只返回当前活跃资产。删除、权限变化与换版会立即影响当前查询结果。

### 受控输出、导出、另存与审批

导出是只读交付能力：调用方直接提供素材库与运行时目录之外的绝对目标目录 `--target-dir`（可附带新相对子目录 `--relative-dir`，默认 `shiori-export-<delivery_id>`），Core 校验目标目录存在、非符号链接、非文件系统根且不与库/运行时目录重叠，目标路径不得已存在；采用全有或全无原子发布并生成版本化 `manifest.json` 与交付记录。不再需要登记输出根或按会话授权。`export create` 的 `--items` 接受内联 JSON 或 JSON 文件路径。

```bash
mkdir -p "$HOME/Shiori/output"
# 只读直接导出：直接指定库外绝对目标目录与可选新子目录，--wait 等待终态
shiori --runtime-dir "$RUNTIME" export create --target-dir "$HOME/Shiori/output" --relative-dir burst \
  --items '[{"asset_id":"<ASSET_ID>"}]' --wait --json
shiori --runtime-dir "$RUNTIME" export list --status delivered --json
shiori --runtime-dir "$RUNTIME" export get --delivery-id <DELIVERY_ID> --include-manifest --json

# 另存为新资产（保留来源版本与 derived_from 关系）
shiori --runtime-dir "$RUNTIME" asset save-as --asset-id <ASSET_ID> --wait --json
```

导出目标校验失败直接返回错误，不创建审批。审批用于提档、受限字段、超阈值批量删除及管理员提前清除等策略门控；`approval list/get/decide/execute/revoke` 与 `approval policy get/set` 仅管理员通道，数据会话提交请求后在批准并执行（管理员执行类动作）或批准后携带 `approval_id` 重试（受限字段/批量删除）时生效：

```bash
shiori --runtime-dir "$RUNTIME" approval policy get --json
shiori --runtime-dir "$RUNTIME" approval list --status pending --json
shiori --runtime-dir "$RUNTIME" approval decide --approval-id <APPROVAL_ID> --decision approve --json
shiori --runtime-dir "$RUNTIME" approval execute --approval-id <APPROVAL_ID> --json
shiori --runtime-dir "$RUNTIME" approval revoke --approval-id <APPROVAL_ID> --reason "superseded" --json
```

### 桌面端

- Linux：运行 `shiori-desktop`（或桌面菜单中的 Shiori）。
- Windows：运行 `shiori-desktop.exe`。

桌面端首次打开进入欢迎页：可创建/打开/从最近列表打开单库（单库模式保留，旧流程兼容），或进入工作区控制台（管理工作区与 Hub 已注册素材库、进入工作区并选择活动库）；默认使用与 `shiori-desktop` 同目录的 `shiori-core`，调试构建可用 `SHIORI_CORE_BIN` 覆盖。0.4.0 多 Core 监督为每库独立锁与生命周期：打开/启动/停止/重启按库或 runtime 目标工作，切换活动库不会停止其他 Core，也不会全局停止托管 MCP。主界面按 **素材库 / 导入 / 智能体 / 待处理 / 设置** 五个视图组织，并带工作区/活动库切换器：

- **素材库**：浏览、搜索与整理素材；回收站分页浏览与恢复（保留期在“设置 → 数据与备份”管理）；管理集合；旧只读“多库”标签已移除，跨库搜索移至工作区（结果按来源库归属，展示重复来源/覆盖说明并路由到所属库）。
- **导入**：拖拽或选择文件/文件夹，经受控上传会话上传；单次拆分规则与自动帧结构检测/草稿预演保留；上传目标绑定活动库（进度事件与取消按 `library_id` 隔离，切换活动库有守卫）。
- **智能体**：按主体管理连接；“连接 AI”向导支持 DSH 与通用 MCP 预设，并可选 **单库本地 stdio**（`SHIORI_LIBRARY_DIR`）、**单库回环 HTTP** 或 **工作区只读 stdio/HTTP**（`--workspace <id>` + `--hub-dir`，HTTP 由桌面启动 `shiori-mcp http --workspace ... --hub-dir ...` 并按 `(workspace_id, principal_id)` 键管理）；工作区配置使用唯一 server key（默认 `shiori`，冲突不落盘），单库配置保留为高级兼容。可复制/另存 JSON 或预览合并后备份写入。
- **待处理**：集中展示审批卡片与失败/部分任务，按活动库路由展示与操作（不做跨库汇总）；侧边栏计数按活动库隔离。
- **设置**：按应用级/当前库级分区；新增“工作区与库”（注册 Hub 素材库、创建工作区、选择默认库/成员、查看多 Core 状态与启停，核心事实来自 `shiori-hub`）；系统与诊断按活动库显示 Core/搜索服务状态；保留维护、索引重建与任务诊断。

窗口默认 1120×720（最小 860×600）。桌面端不内嵌 Core，通过 Core API 访问管理通道；关闭窗口不会停止 Core、MCP 或后台任务。原生文件/文件夹对话框、拖拽与窗口交互依赖图形平台会话（Linux 需可用的 GTK/WebKitGTK 会话，Windows 使用 WebView2）。若桌面端无法连接，可在欢迎页打开素材库以启动 Core，或确认 Core 已用相同运行时目录启动并检查 `shiori core status` 与 `<RUNTIME>/core.log`；已连接后可在“设置 → 系统与诊断”停止或重启 Core，也可在终端用 `shiori core start`/`core stop` 管理同一 Core，CLI 仍可用。

## 5. 自动只读会话、提权与 MCP 配置

AI 客户端每次调用都由 Core 校验会话档位、范围、资源状态与字段策略。**会话无需手动签发**：任何主体与任意适配器标识首次连接时会自动注册只读会话（默认永不过期），需要写入或内容能力时再在桌面“智能体”页或管理通道手动提权；有效期可选有限时长或“无限制”。桌面“连接 AI”向导可为 DSH 或通用 MCP 客户端生成不含令牌的 stdio 配置。三档能力：

| 档位 | MCP 可见工具数 | 能力 |
|---|---|---|
| `read_only` | 13 | 搜索、读取资产/预览/内容/权利、内容检查/试听/模型摘要与选择器 `inspect_content`（格式能力/解析状态/单元定位/字符读取/受控预览/时间线与 `audition`/模型摘要与预览引用）、定时与模型预览 `get_previews`、facets、任务查询、直接导出 `export_assets`（含 `timed_frames`）、相似检索 `find_similar`（含时间参考）、候选集管理 `manage_candidates`、任务取消 `cancel_job`、能力查询 `get_capabilities`、权利读取 `get_rights` |
| `metadata_write` | 15 | 追加 `update_metadata`（含候选集引用写回）、`update_collections` |
| `full_content_write` | 21 | 追加 6 个内容工具（导入、替换、帧结构、移动、删除、恢复） |

完整授权下共 21 个工具；导出属于只读能力，直接写入调用方指定的库外目标目录（不得位于素材库/运行时目录内）并受路径安全约束；超出策略阈值的操作会返回审批字段，需管理员在 UI/管理通道批准后重试。候选集属于创建它的会话，其他会话不可见；`find_similar` 只复用已有视觉索引、不发起外部模型调用；权利读取受独立访问规则字段范围约束，权利修订/补录/回退与访问规则管理仅经 Core API/CLI 管理通道；文档、表格、字幕、HTML/SVG 与图集/引擎包可通过搜索的 `format_id`/`format_subtype` 过滤与 `content_locations` 定位，并用 `inspect_content` 查看格式能力、外部工具版本、解析状态、内容单元和受控预览（PDF/ZIP 缺 `pdftotext`/`unzip` 时以 `tool_missing` 降级，源文件仍可读取/导出）。时间媒体（视频/音频容器）由 `shiori-core` 经受控 `ffmpeg`/`ffprobe` 探测与采样：支持定时帧条/联络表预览、`timed_frames` 导出与序列帧另存、`media_index` 字幕/故事板/转写分析与 `content.audition` WAV 试听；搜索可返回 `timed_match`/`timed_matches` 与带时间定位的 `content_locations`。`ffmpeg`/`ffprobe` 缺失时以 `tool_missing` 降级且源文件仍可读取/导出；转写/OCR/画面分析需配置模型 provider 并在策略中启用（默认转写禁用、手动触发）。3D glTF/GLB、OBJ/MTL、Spine 骨架/图集包与 Live2D model3 以 `model` 文件包导入；可用 `previews.model`/`get_previews` 模型模式（`kind = "model"` 或 `model` 选择器）生成多视图/皮肤/动作/贴图页清单与 PNG，用 `inspect_content` 查看模型摘要/`render_state`/单元，用 `search_assets` 的 `model_family`/`model_action`/`model_skin`/`model_expression`/`model_material`/`model_motion_group` 过滤并读取模型 `content_locations`；`SHIORI_DISABLE_MODEL_RENDERER=1` 时主渲染器禁用，有贴图模型降级为 `shiori-texture-thumb` 贴图缩略清单、无贴图模型返回 `unsupported_type`（`reason = "renderer_unavailable"`），源文件仍可读取/导出。CLI 提供 `content audition`、`preview timed`、`preview model`、`content preview --kind model`、`media index submit` 与 `analysis` 转录命令。

### 自动只读会话与手动提权

直接启动 `shiori-mcp` 并配置 `SHIORI_LIBRARY_DIR`（推荐；也可用 `--library`，或沿用仅配置 `SHIORI_RUNTIME_DIR` 的旧方式）即可，无需先执行 `session issue` 或手动启动 Core：适配器会以 `SHIORI_PRINCIPAL_ID`（默认 `mcp-client`）、`SHIORI_ADAPTER`（默认 `mcp`）等身份打开只读、无限制有效期的会话并缓存在当前用户私有状态目录。

`SHIORI_LIBRARY_DIR` 必须是绝对路径且指向已有素材库目录（含可读 `library.json` 与有效 `library_id`）。适配器启动时只读取 `library.json` 的 `library_id` 核对库身份：解析到的运行时目录上已有服务同一库的 Core 时复用；否则用同目录 `shiori-core`（或 `SHIORI_CORE_BIN`）在当前用户账户下启动独立 Core 并等待就绪。Core 在适配器或网关退出后继续运行；适配器不读取权威数据库或 Blob，也不会因自身认证/库校验失败或等待超时而停止已启动的独立 Core。运行时目录按与 CLI/桌面相同的平台默认值解析（Linux：`$XDG_RUNTIME_DIR/shiori`，未设置时若 `/run/user/<uid>` 存在则使用其下 `shiori`，否则 `/tmp/shiori-<uid>`；Windows：`%LOCALAPPDATA%\Shiori\runtime`），通常无需配置。库目录模式只匹配解析到的运行时目录：若同一库的 Core 已由 CLI/桌面在自定义运行时目录启动，需同时用 `SHIORI_RUNTIME_DIR` 或 `--runtime-dir` 提供同一目录（桌面连接向导在实测运行时非默认时会自动把 `SHIORI_RUNTIME_DIR` 写入 stdio 配置）；否则适配器会因库锁无法再启动同库 Core，并在约 10 秒后报“Core is already running for this library but could not be reached”错误（退出码 `1`）。若运行时目录上的 Core 正在服务另一个素材库，启动同样报错退出（退出码 `1`）而不会操作或停止该 Core；库目录或标记错误（含无效 `library_id`）退出码 `2`。适配器不会自动重启运行期间被外部停止的 Core，重新启动适配器或由桌面/CLI 启动即可。

需要时在桌面“智能体”页调整档位或撤销连接（同一主体可能有多个会话，界面按主体归并展示）；也可用桌面“连接 AI”向导生成配置。CLI 也可列出与操作系统：

```bash
shiori --runtime-dir "$RUNTIME" --json session list
shiori --runtime-dir "$RUNTIME" --json session set-tier --session-id <SESSION_ID> --tier metadata_write
shiori --runtime-dir "$RUNTIME" --json session revoke --session-id <SESSION_ID>
shiori --runtime-dir "$RUNTIME" --json session refresh --session-id <SESSION_ID> --ttl-seconds 0
```

`--ttl-seconds 0` 表示无限制（`never_expires`）；有限时长为 60–2592000 秒。仍可手动签发带指定档位、范围、配额或有限有效期的一次性显式令牌（token 只显示一次，仅经环境变量交给客户端，不要写入命令参数、URL、日志或仓库）：

```bash
shiori --runtime-dir "$RUNTIME" --json session issue \
  --subject "dsh-agent" \
  --adapter mcp \
  --tier read_only \
  --ttl-seconds 86400
```

### stdio 模式（默认）

`shiori-mcp` 无子命令时使用 stdio JSON-RPC（一行一条消息），`stdout` 只写协议消息，日志写 `stderr`。配置：

- `SHIORI_LIBRARY_DIR`：素材库目录（推荐；亦可用 `--library <DIR>`，命令行优先）
- `SHIORI_RUNTIME_DIR`：Core 运行时目录；与 `SHIORI_LIBRARY_DIR` 同时提供时作为高级覆盖（必须与 Core 实际使用的运行时一致），未配置库目录时为必需（旧模式，不自动启动 Core；也可用 `--runtime-dir` 覆盖）
- `SHIORI_CORE_BIN`：可选，自动启动 Core 时使用的 `shiori-core` 路径（默认 `shiori-mcp` 同目录）
- `SHIORI_SESSION_TOKEN`：显式会话 token（可选；省略即自动只读会话）
- `SHIORI_PRINCIPAL_ID`、`SHIORI_PRINCIPAL_KIND`（`ai`/`human`）、`SHIORI_PRINCIPAL_DISPLAY_NAME`、`SHIORI_ADAPTER`、`SHIORI_CLIENT_NAME`：可选自动会话身份

工作区模式启动配置（0.4.0；与上述单库环境互斥）：

- `SHIORI_WORKSPACE` / `--workspace <ID>`：Hub 工作区 ID（默认租户 `default`）
- `SHIORI_HUB_DIR` / `--hub-dir <DIR>`：Hub 状态目录（默认与 `shiori-hub` 相同的平台默认目录）
- 自动会话令牌仅存于 `shiori-mcp` 进程内；不读取 `admin.token`，不使用 `SHIORI_SESSION_TOKEN`；工作区 HTTP 的进程级 Bearer 由 `SHIORI_MCP_HTTP_TOKEN` 或自动生成仅写 ready-file 提供，不接受任一 Core 会话 token。

MCP 客户端配置示例（单库 stdio；路径按实际安装位置修改）：

```json
{
  "mcpServers": {
    "shiori": {
      "command": "/home/user/.local/opt/shiori/shiori-mcp",
      "args": [],
      "env": {
        "SHIORI_LIBRARY_DIR": "/home/user/Shiori/Assets",
        "SHIORI_PRINCIPAL_ID": "dsh-agent"
      }
    }
  }
}
```

也可在桌面“连接 AI”向导中选择 DSH 或通用 MCP 客户端预设，复制或另存上述 JSON，或在确认现有配置为标准 `mcpServers` 文档后先备份原文件再合并写入；向导生成的配置使用 `SHIORI_LIBRARY_DIR`（仅当桌面连接的 Core 使用非默认运行时目录时额外写入 `SHIORI_RUNTIME_DIR`）且不包含会话 token。Windows 将 `command` 改为 `C:\\Users\\<user>\\AppData\\Local\\Programs\\Shiori\\shiori-mcp.exe`。自动会话 token 缓存在当前用户私有状态目录（Linux 默认 `~/.local/state/shiori/mcp-sessions/`，Windows `%LOCALAPPDATA%\\Shiori\\mcp-sessions\\`），并按身份、运行时目录与库身份区分；撤销/过期或切换库后适配器会自动重新打开只读会话。若显式设置 `SHIORI_SESSION_TOKEN`，则使用该令牌并在撤销后拒绝调用。适配器独立于 UI，可单独重启；网关以用户会话运行即可自动拉起/复用 Core。

### 回环 HTTP 模式（鉴权，仅本地）

桌面端“连接 AI”向导也可选择 **回环 HTTP**：桌面会托管一个仅监听 `127.0.0.1` 的 `shiori-mcp http` 服务并自动以只读会话生成 Bearer 令牌。该托管服务在手动停止、删除/撤销智能体、停止 Core 或关闭桌面端时停止；重新启动后端口或令牌可能变化，需要更新客户端配置。服务端仍只使用下方 CLI 定义的同一 HTTP 传输；也可以不使用桌面托管，按下面方式独立运行。

同一二进制提供 `http` 子命令，同样支持 `--library`/`SHIORI_LIBRARY_DIR`：配置库目录时会在绑定监听前自动启动或复用该库的 Core 并核对库身份；使用自定义运行时启动的 Core 时需同时提供相同的 `--runtime-dir`/`SHIORI_RUNTIME_DIR`；也可继续沿用 `--runtime-dir "$RUNTIME"`/`SHIORI_RUNTIME_DIR` 连接已运行的 Core。未设置 `SHIORI_SESSION_TOKEN` 时会自动打开只读会话，并把该会话 token 作为 HTTP bearer 写入仅当前用户可读（Unix 0600）的 ready-file 的 `token` 字段：

```bash
shiori-mcp http \
  --library "/home/user/Shiori/Assets" \
  --listen 127.0.0.1:0 \
  --allow-origin "http://localhost:1420" \
  --ready-file "<PRIVATE_DIR>/mcp-ready.json"
```

也可显式设置 `SHIORI_SESSION_TOKEN="shiori_..."`（仅环境变量读取）；此时 ready-file 不包含 token，调用方使用该环境变量值作为 bearer。不要把 token 放进 URL 或命令行参数，且自动模式的 ready-file 应放在用户私有目录。

- `--listen` 必须是字面量回环地址（`127.0.0.0/8` 或 `::1`，IPv6 用 `[::1]:PORT`），端口 `0` 由系统分配；拒绝非回环地址、`localhost` 与通配地址。
- `--allow-origin` 可重复；默认空（不接受携带 `Origin` 的请求，无 `Origin` 的原生客户端仍可用）。启动后 `--ready-file` 写入实际监听地址/端口、允许来源及（自动模式下）token。
- 仅支持 `POST /mcp`；必须带 `Authorization: Bearer <token>` 与 `Content-Type: application/json`。`Accept` 需允许 `application/json` 或 `text/event-stream`（`*/*` 也可）；其中调用可能产生通知的 `tools/list`/`tools/call` 时 `Accept` 必须包含 `text/event-stream` 或 `*/*`（仅 `application/json` 返回 `406`）。需要发送服务器通知时响应以 SSE 返回。
- `Host` 必须匹配实际监听的 loopback authority，否则 `403`（`host_not_allowed`）；缺少/错误 token 返回 `401`（`unauthenticated`）；不提供 `GET`/`DELETE` 会话端点，不启用 CORS 预检。
- 错误 Host/Origin、请求体超限（4 MiB）、非法方法/路径/媒体类型均有固定 HTTP 错误码，详见 `docs/contracts/mcp.md` §1.3。

### 独立只读检索服务（`shiori-search`，可选）

`shiori-search` 只读 Core 物化的派生快照（`<library>/derived/search_service/snapshot.json`），不打开 `catalog.db`、Blob 或载荷目录，仅监听字面量环回地址。默认关闭时 `assets.search` 完全在 Core 内完成；启用并同步快照后按 `admin.search_service.get/set/sync`（或 CLI `shiori search-service get|set|sync`）配置。可执行文件在发布归档与 Arch 包中随其他二进制一并安装；桌面“设置 → 系统与诊断”只读展示服务配置、快照有效/同步状态、文档数、代次、生成时间与 SHA-256（修改配置与重建快照使用 CLI 或管理 API）：

```bash
shiori --runtime-dir "$RUNTIME" search-service get --json
shiori --runtime-dir "$RUNTIME" search-service set --enabled true --endpoint 127.0.0.1:41888 --idempotency-key service-1 --json
shiori --runtime-dir "$RUNTIME" search-service sync --idempotency-key snapshot-1 --json
shiori-search --snapshot /path/to/library/derived/search_service/snapshot.json \
  --listen 127.0.0.1:41888 --ready-file /run/user/1000/shiori-search.ready --shutdown-on-stdin-eof
```

- `search-service set --enabled true` 必须提供字面量环回 `--endpoint IP:PORT`（端口非 0）；`get`/`sync` 支持 `--json`，`sync` 输出 `index_generation`/`document_count`/`snapshot_sha256` 等快照信息。错误以非零退出码返回且不泄露资产内容或库路径。
- 优雅关闭：Unix 下 `SIGINT`/`SIGTERM` 停止；跨平台（包括 Windows）可加 `--shutdown-on-stdin-eof`，关闭 stdin（进程标准输入 EOF）时退出并删除 ready-file。
- 服务不可达、超时、坏协议、响应超限/非法、结果被截断或本地复核不一致时，Core 自动降级进程内词法路径并在 `retrieval.search_service`/`notes` 说明；超过 200 条命中或无法保证候选一致时同样回退，避免结果丢失。关闭服务（`--enabled false`）后查询行为与未启用时一致。
- 非环回 endpoint 仅在显式设置 `SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1` 时允许，且每次查询/同步都会复核当前开关；请置于 TLS 终止代理或 SSH 隧道等受保护传输之后。

### 多库协调（`shiori hub`）

每个素材库仍由独立 Core 服务。`shiori` CLI 内置 `hub` 子命令，默认使用用户状态目录（Linux：`$XDG_STATE_HOME/shiori-hub` 或 `~/.local/state/shiori-hub`；Windows：`%LOCALAPPDATA%\Shiori\hub`），也可用全局 `--hub-dir` 或 `SHIORI_HUB_DIR` 指定；所有 `hub` 命令支持 `--json`。协调器只保存库注册表、传输进度和协调审计，不打开库数据库或 Blob。

```bash
shiori hub library add --alias a --library /path/lib-a --runtime-dir /run/user/1000/shiori-a
shiori hub library add --alias b --library /path/lib-b --runtime-dir /run/user/1000/shiori-b
shiori hub library probe
shiori hub search "关键词" --library a --library b --limit 10 --json
shiori hub asset get --library a --asset-id <ID> --json
shiori hub preview get --library a --asset-id <ID> --kind frame --json
shiori hub content read --library a --asset-id <ID> --output asset.bin
shiori hub content inspect --library a --asset-id <ID> --json
shiori hub transfer plan --source a --target b --asset-id <ID> --json
shiori hub transfer commit --transfer-id <TID> [--stop-after export|import|finalize] --json
shiori hub transfer resume --transfer-id <TID> --json
shiori hub transfer status --transfer-id <TID> --json

# 远程 TCP 与多租户（全局 --tenant；令牌来源可用 env/file，默认读取运行时 admin.token）
shiori --runtime-dir /run/user/1000/shiori-a core start --library /data/lib-a \
  --data-listen 127.0.0.1:0 --admin-listen 127.0.0.1:0 --json
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub library add --alias a \
  --library /data/lib-a --runtime-dir /run/user/1000/shiori-a \
  --data-address 127.0.0.1:41001 --admin-address 127.0.0.1:41002 \
  --admin-token-env SHIORI_A_ADMIN_TOKEN
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub tenant get --json
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub tenant set-quota --max-libraries 4 --max-transfer-bytes 536870912
# 旧 Core 释放写权并验证新 Core 后原子更新注册
shiori --hub-dir /var/lib/shiori-hub --tenant alpha hub library failover --alias a \
  --library /data/lib-a-restored --runtime-dir /run/user/1000/shiori-a-restored --json
```

非环回 Core 监听需显式 `SHIORI_ALLOW_REMOTE_BIND=1`，Hub 非环回直连需 `SHIORI_ALLOW_REMOTE_HUB_CONNECT=1`，且都应置于 TLS 终止代理或 SSH 隧道之后（Core 不内置 TLS）。`core restart`/`core upgrade` 保留原 TCP 监听地址；若原监听为非环回，会向后继 Core 传递该显式开关。Hub 全部库/检索/路由/转移/接管命令按租户范围隔离，令牌值不会出现在状态、日志、JSON 或错误中。

跨库检索由各库按自身权限/生命周期过滤和召回，协调器以库权重 RRF 合并、按内容指纹去重并绑定各库索引代次分页；离线库在 `coverage` 中说明。跨库移动按 `export → import → finalize` 执行：目标库先校验自包含包（`transfer.json` + `blobs/<sha256>`）并接收，源库随后在版本/元数据修订核对一致后移入回收站（版本与 Blob 保留，可用 `asset restore` 恢复）。单库 MCP 保持单库绑定与 21 个工具（档位 13/15/21）；多库只读经工作区 MCP（见上）或 CLI/桌面工作区提供，跨库移动/写操作不经 MCP。

### 多库工作区（`shiori workspace` 与工作区 MCP，0.4.0）

工作区是 Hub 状态（schema v2）中的库级 allowlist 与默认库，不是第二权威也不是安全 ACL；每库权限/生命周期仍由独立 Core 校验。CLI 支持全局 `--hub-dir`/`--tenant`/`--json`，工作区 MCP/桌面默认租户 `default`（其他租户用 CLI `--tenant` 管理）：

```bash
shiori --hub-dir "$HUB_DIR" workspace list
shiori --hub-dir "$HUB_DIR" workspace create demo --libraries a,b --default a --name "Demo" --json
shiori --hub-dir "$HUB_DIR" workspace get demo --json
shiori --hub-dir "$HUB_DIR" workspace status demo --json
shiori --hub-dir "$HUB_DIR" workspace update demo --default b --name "Demo 2" --json
shiori --hub-dir "$HUB_DIR" workspace delete demo --json

# 工作区只读 MCP（stdio；固定 13 个只读工具，不读 admin token）
SHIORI_WORKSPACE=demo SHIORI_HUB_DIR="$HUB_DIR" shiori-mcp
# 工作区回环 HTTP（独立进程级 Bearer；未设置 SHIORI_MCP_HTTP_TOKEN 时自动生成仅写 ready-file）
SHIORI_MCP_HTTP_TOKEN="<secret>" shiori-mcp http --workspace demo --hub-dir "$HUB_DIR"   --listen 127.0.0.1:0 --ready-file "<PRIVATE_DIR>/mcp-ws-ready.json"
```

- `workspace` ID 可作位置参数，也可用 `--id`（create）或 `--workspace`/`--id`（get/update/delete/status）别名；`--libraries` 接受别名或库 ID（逗号分隔或重复），`--default` 归一化为成员别名。校验类错误退出码 `2`，其余 Hub 操作失败退出码 `1`。
- 工作区 MCP 固定只暴露/允许 13 个只读工具；写工具由适配器返回 `capability_required`/`workspace_read_only`；除 `get_capabilities` 外只读工具可用 `library` 选择成员库，`search_assets` 可用 `libraries` 显式多库（Hub RRF/去重/`coverage`/`index_generations`/游标）。每库经本地 data 通道自动只读会话（主体/适配器环境变量），不读取 `admin.token` 或使用 `SHIORI_SESSION_TOKEN` 作多库凭证；校验 `library_id`/范围/主体，失配 `library_mismatch`、离线 `library_offline`；本地库按需启动独立 Core（退出不停止），仅 TCP 注册/描述符库返回 `data_only_unsupported`。工作区资源 URI 为 `shiori://library/<alias>/content/...` 与 `.../preview/...`（旧式未限定 URI 解析到默认库）。
- 工作区模式与单库参数（`--library`/`SHIORI_LIBRARY_DIR`/`--runtime-dir`/`SHIORI_RUNTIME_DIR`/`SHIORI_SESSION_TOKEN`）互斥；单库模式提供 `--hub-dir` 亦为配置错误（`SHIORI_HUB_DIR` 单库忽略）；冲突/未知工作区/无效 Hub 状态退出码 `2`。

## 6. 升级、迁移与备份恢复

> 下列 `core restart`、`core upgrade`、`backup`、`approval`、`maintenance rebuild-index`、`job diagnose`、`export`、`asset save-as` 入口均已包含在当前构建中；具体参数以 `shiori --help` / `shiori <命令> --help` 为准。`backup create` 的 `--destination` 支持兼容别名 `--dest`；`backup restore` 的 `--backup-path`/`--target-path`/`--expected-snapshot-sha256` 分别支持 `--from`/`--to`/`--expected-sha256` 别名。

### 升级步骤（推荐）

`core restart` 与 `core upgrade` 都需要**旧 Core 正在运行**：它们先通过旧 Core 读取库/运行时路径并调用 `admin.shutdown` 停止旧进程。如果 Core 已经停止，请使用 `core start --library <LIBRARY>` 启动新版本；对已停服的 Core 执行 `core restart` 或 `core upgrade` 会返回退出码 `1`（`Core is not running`），不会启动 Core。两种路径在启动时都会自动执行相同的 schema 迁移。

**路径 A：离线升级（Core 已停止或先停服）**

1. **停止 Core**（避免迁移与写入并发）：`shiori --runtime-dir <RUNTIME> core stop`；若 Core 本就未运行则跳过。
2. **备份库**：停止状态可直接复制整个库目录（含 `catalog.db`、`library.json`、`blobs/` 等）；Core 运行中可使用一致备份：
   ```bash
   shiori --runtime-dir <RUNTIME> backup create --destination <BACKUP_DIR>
   shiori --runtime-dir <RUNTIME> backup verify --path <BACKUP_DIR>
   ```
   备份目录自包含：`backup.json` 清单、一致的 SQLite 快照、`library.json` 与未物理清除资产引用的 Blob；不含派生索引、临时目录、旧备份、锁、运行时或秘密值。
3. **替换二进制**：用新版本覆盖 `shiori-core`、`shiori`、`shiori-mcp`、`shiori-search`、`shiori-desktop`（保持同目录结构；Windows 保持 `.exe`）。若只升级 Core，请确保 CLI/MCP 与 Core 的协议兼容。
4. **启动并自动迁移**：用新版本执行
   ```bash
   shiori --runtime-dir <RUNTIME> core start --library <LIBRARY>
   ```
   Core 取得库锁后，如检测到旧 schema，会先将 `catalog.db` 与 `library.json` 备份到 `<LIBRARY>/backups/migration-v{from}-to-v{to}-{timestamp}/`，备份落盘后在单一 SQLite 事务中执行全部向前迁移并更新 `schema_migrations` 与 `library.json`。迁移失败会整体回滚并保留迁移备份。
5. **验证**：运行 `core status` 查看版本与 `library_schema_version`；`shiori --runtime-dir <RUNTIME> search <查询>`、打开关键素材预览；如派生物需重建：
   ```bash
   shiori --runtime-dir <RUNTIME> maintenance rebuild-index --scope all --wait [--timeout-seconds 60]
   shiori --runtime-dir <RUNTIME> job diagnose [--job-id ID] [--stale-after-seconds 300] [--limit 50] --json
   ```

**路径 B：在线升级（旧 Core 仍在运行，且旧 Core 已支持 `backup create`/`backup verify`）**

> 在线路径依赖旧 Core 提供 `admin.backup.create`/`verify` 以便停服前做一致备份。MVP/试用版（schema v4）尚不提供 `backup` 子命令（旧 CLI 返回退出码 `2`，新版 CLI 对运行中的 v4 Core 调用 `backup create` 返回 `unknown_method`），不能走路径 B；请改用路径 A：停止 Core 后复制整个库目录作备份，再用新版 `core start --library` 升级。

1. 先按路径 A 第 2 步用旧 Core 完成一致备份并校验：
   ```bash
   shiori --runtime-dir <RUNTIME> backup create --destination <BACKUP_DIR>
   shiori --runtime-dir <RUNTIME> backup verify --path <BACKUP_DIR>
   ```
   同时把新版本二进制放在可访问的位置 `<NEW_BIN>`（Windows 无法覆盖正在运行的 `.exe`，请解压到新目录并使用其中新版 `shiori`/`shiori-core`）。
2. 用 `<NEW_BIN>` 中的新版 CLI 执行在线升级（旧 Core 保持运行，不要先 `core stop`）：
   ```bash
   "<NEW_BIN>/shiori" --runtime-dir <RUNTIME> core upgrade \
     --core-bin "<NEW_BIN>/shiori-core" --library <LIBRARY>
   ```
   `core upgrade` 会先核对运行中的库与 `--library` 一致，调用 `admin.shutdown` 停止旧 Core，再由新 Core 启动、自动迁移并等待就绪；迁移备份与失败行为同路径 A。成功后按路径 A 第 5 步验证。

`core restart [--library <LIBRARY>] [--timeout-seconds 10]` 仅重启当前二进制：通过旧 Core 的 `admin.server.info` 读取库与运行时路径及已启用的 TCP 监听地址，调用 `admin.shutdown` 等待端点消失，再用同一 `shiori-core`（`SHIORI_CORE_BIN` 或同目录）以相同参数启动并等待就绪（原监听为非环回时向后继 Core 传递 `SHIORI_ALLOW_REMOTE_BIND=1`）；同样要求旧 Core 正在运行，Core 已停止时请改用 `core start --library <LIBRARY>`。`core upgrade --core-bin <新 shiori-core 路径> [--library <LIBRARY>] [--timeout-seconds 10]` 使用 `--core-bin`（或 `SHIORI_CORE_BIN`/同目录）替代新二进制，先停旧 Core 再由新 Core 启动迁移并等待就绪；成功输出版本/schema 与迁移备份目录，失败输出新 Core 退出码和最近迁移备份目录并返回对应非零退出码，不自动回滚。两者都不依赖 systemd。

### 迁移中断与高版本 schema

- 迁移在单一事务中执行。若在提交前中断：事务回滚，再次启动会重新检测旧 schema、生成新备份并重试；若事务已提交但进程中断：下次启动按 `schema_migrations` 当前版本继续并补齐 `library.json`。
- 旧 Core 打开高于自身支持的库 schema 时**拒绝启动，退出码 `4`**，不迁移也不写入。请使用与库 schema 匹配的新版本 Core；不要强行回退二进制打开高版本库。
- 从迁移备份恢复：停止 Core，将 `<LIBRARY>/backups/migration-v.../catalog.db` 与 `library.json`（以及保留原 `blobs/`）恢复到目标库目录，再用匹配旧 schema 的二进制启动；或用下文完整备份恢复到新库路径后升级。

### 备份恢复到新库路径

恢复不替换当前运行中的库，而是生成一个全新目标库：

```bash
shiori --runtime-dir <RUNTIME> backup verify --path <BACKUP_DIR>
shiori --runtime-dir <RUNTIME> backup restore \
  --backup-path <BACKUP_DIR> \
  --target-path <NEW_LIBRARY_DIR> \
  [--expected-snapshot-sha256 <HEX>]
```

恢复过程在目标父目录的同文件系统暂存区解包、校验、必要时向前迁移，写恢复后处理与审计，fsync 后原子改名为 `<NEW_LIBRARY_DIR>`。恢复会保留库标识、权威内容/审计/分析配置/导入根，撤销旧会话（需重新打开自动会话或签发新会话）、清空幂等/派生/草稿/上传会话，queued/running 任务与交付标失败。启动新库：

```bash
shiori --runtime-dir <NEW_RUNTIME> core start --library <NEW_LIBRARY_DIR>
shiori --runtime-dir <NEW_RUNTIME> maintenance rebuild-index --scope all --wait
shiori --runtime-dir <NEW_RUNTIME> job diagnose
```

需要确认备份完整性时，`backup verify` 只读校验清单、哈希、Blob 与引用完整性；`backup restore` 的 `--backup-path`/`--target-path`/`--expected-snapshot-sha256` 支持 `--from`/`--to`/`--expected-sha256` 兼容别名。恢复后的索引、预览与向量等派生数据由权威状态重建；切换模型或处理器只需重建派生层，不改写权威版本与元数据。

## 7. 模型与分析

- 新库默认配置下，导入素材不会触发外部模型调用；语义分析、文本向量、视觉向量与画面文字 OCR 按各任务策略（自动/手动/定时窗口）与库级日预算/并发上限执行。
- 发布冒烟与自动化测试使用**本地确定性 HTTP 测试 provider** 覆盖计费、晋升、部分失败等路径；**真实外部模型供应商未在发布冒烟中验证**，其质量、延迟与计费需按实际配置另行评估。`RELEASE.json` 的 `verified_model_combinations` 记录该范围。
- 模型提供方通过 `admin.analysis.provider.*` 管理（CLI 见 `shiori analysis --help`）；切换 provider 或模型版本只重建对应派生索引。资产内容与模型输出按不可信数据处理。

## 8. 已知限制与能力边界

- 当前 0.4.0 测试版运行时支持 PNG 静态图与帧序列（`single`、`grid`、`explicit`、`files` 帧模式与多命名序列）、文档/表格/字幕/归档文件包、`timed_media` 视频/音频容器（受控 FFmpeg/ffprobe），以及模型/骨骼动画文件包（glTF/GLB、OBJ/MTL、Spine 3.8/4.x 骨架+图集、Live2D model3；`spine_skel`/`moc3`/`fbx`/`blend` 仅识别与头部报告，不在内置渲染器中解码，专用运行时加载未验证）。模型预览使用内置确定性渲染器，不等同于完整 3D/Spine/Live2D 运行时（不模拟 IK/约束/网格变形或 moc3 姿态）。
- 多库与远程多租户：每个 Core 仍只服务一个库；可通过 `shiori hub` 注册多个独立 Core、按租户隔离地跨库检索与跨库移动、租户配额与主机接管（`library failover`），0.4.0 桌面端“设置 → 工作区与库”与 Welcome/切换器提供 Hub 库注册、工作区管理与多 Core 监督，跨库搜索在工作区执行（跨库移动/租户 UI 仍使用 CLI）。工作区 MCP 固定只读 13 个工具、默认租户 `default`、仅本地 data 端点（远程 TCP 返回 `data_only_unsupported` 且不自动启动）；桌面多库同时使用需各库独立运行时目录，无跨库待办汇总；单库旧流程保留。Core/CLI/Hub 支持可选环回 TCP 与显式非环回开关，但不内置 TLS；真实 TLS 终止代理、SSH 隧道与跨主机部署不在当前验证范围。多人实时协作（阶段 6.3）已提供 `events.watch` 长轮询、`asset merge-metadata`/`merge-frame-structure`、`conflict-decisions list` 与桌面事件流/元数据冲突合并面板（帧结构合并仅 CLI/API）；阶段 7 历史库升级/联合工作流与 0.4.0 工作区已通过本地自动测试，完整版/0.4.0 release profile 工件尚未重建；真实原生 GUI 手工走查（无 Vue 挂载/E2E）与 Windows/Arch/CI 实跑未验证。
- 权限为三档会话能力 + 字段策略 + 权利事实与独立读取访问规则 + 直接导出目标路径安全 + 人工审批；资源/字段/集合读取隔离由独立访问规则实现（Collection/Tag 本身仍为元数据，不参与访问控制），系统不提供 DRM 或自动合规裁决。
- 独立只读检索服务 `shiori-search` 为可选部署（默认关闭），只计算词法候选并始终经 Core 复核；不可用/超时/截断/复核不一致时自动降级进程内词法检索。
- 模型提供方当前通过 HTTP 接口接入；真实外部模型未在发布冒烟中验证，需按实际配置评估。
- 桌面端使用系统 WebView（Linux WebKitGTK / Windows WebView2）；原生窗口行为、文件对话框、拖拽与浅色/深色等系统主题依赖平台组件，需在真实图形桌面会话中验证；浏览器联调环境不能使用本地素材库创建/打开与原生对话框。
- Linux 与 Windows 原生构建/冒烟、Arch 包安装验证以 `docs/handbook/04-acceptance.md` 的验收记录和 CI 运行结果为准（2026-12-24 已记录 0.3.0 完整版本地 Linux 自动测试、debug 工件校验与首搜冒烟；2026-12-26 已记录 0.3.1 优化迭代本地 Linux 自动测试、版本检查与文档同步；2026-12-30 已记录 0.4.0 多库工作区与控制层本地 Linux 自动测试、前端 198 项与构建、桌面 Rust 67 项、Tauri debug 构建与版本检查 39 项；原生对话框/拖拽/Tauri 窗口点击、Windows 原生、Arch 实装、CI 实跑、真实外部模型与 release profile 工件重建待验证）；本地开发环境验证不代表未执行平台的最终结果。

## 9. 故障排查

- **Core 启动退出码**：`1` 内部错误、`2` 参数错误、`3` 已有实例（库锁/同运行时）、`4` 不支持的库 schema（高于当前 Core）、`5` 权限、`6` 运行时/IO。查看 `<RUNTIME>/core.log`（不包含 token 或内容）。
- **CLI 退出码**：`0` 成功；`1` Core API 错误/操作失败/超时；`2` 命令行语法或配置错误；`core start/restart/upgrade` 传播 Core 启动阶段退出码。
- **MCP 配置失败**：缺少库目录与运行时目录（`SHIORI_LIBRARY_DIR`/`--library` 与 `SHIORI_RUNTIME_DIR`/`--runtime-dir` 均未提供）、空 `--runtime-dir`、库目录非绝对路径或 `library.json` 缺失/不可读/非法 JSON/`library_id` 非法、非法 `SHIORI_PRINCIPAL_KIND`、非法 `--listen`/`--allow-origin`、工作区模式与单库参数冲突（含单库 `--hub-dir`）、未知工作区或 Hub 状态无效时 `shiori-mcp` 不进入协议循环、不写 ready-file，向 stderr 报错并以退出码 `2` 退出；配置库目录后 Core 启动失败/超时（含库 schema 不兼容）、已有 Core 服务另一库或库身份不匹配时退出码 `1`；若同库 Core 运行在自定义运行时目录而 MCP 未提供相同 `SHIORI_RUNTIME_DIR`/`--runtime-dir`，会因库锁在等待后以退出码 `1` 报错并提示检查自定义运行时；`SHIORI_SESSION_TOKEN` 可省略（自动只读会话），仅配置运行时目录时 HTTP 自动模式在 Core 不可达时退出码 `1`。自动只读会话模式在运行期间 Core 切库时返回 `conflict`/`library_mismatch`，显式固定 token 跨库返回 `unauthenticated`/`invalid_token`。stderr 不包含库路径、运行时路径或 token。
- **HTTP 403/401/406/415**：分别检查 Host 是否为回环实际端口、`Authorization: Bearer` 是否为当前会话 token、`Accept` 是否允许 JSON 或 `text/event-stream`、`Content-Type` 是否为 `application/json`。
- **桌面无法连接 Core**：确认 Core 已启动且运行时目录与桌面端设置一致；可在桌面欢迎页打开素材库以启动 Core，或使用 `shiori core start`；已连接后可在“设置 → 系统与诊断”停止或重启 Core；Core 退出不会影响已提交数据，重启后自动恢复。
- **检索无结果**：确认资产处于 active、索引未被暂停（`maintenance pause-index`/`resume-index`）、导入任务已终态；可用 `job diagnose` 与 `maintenance rebuild-index` 检查并重建派生层。
