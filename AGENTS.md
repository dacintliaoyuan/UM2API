# AGENTS.md

`UM2API` 的项目级入口。本文件只写本项目特有的事实和导航。

## 1. 项目特有事实

- **仓库根就是应用根**：`desktop/`、`rust/`、`scripts/`、`tests/`、`docs/` 都在根级，没有上一级目录。**云端功能已迁往私有仓库 `UM2API-Cloud`**（2026-12-25，#214）：云端控制台 8002、分享网关 8003、broker、`um-cloud-deploy/`、`share/`、`web/` 与 `um-store`/`um-ops` crate 均不在本仓库。本仓库只保留桌面本机网关。
- **桌面 App** 使用独立的 GPUI Kit crate `desktop/`（不在 `rust/` workspace 内），二进制为 `um-desktop`。支持首启跳过、单个 UM 账号登录与更换、六页控制台和托盘驻留。安装版设置保存在 `%LOCALAPPDATA%\UM2API\desktop.json`，便携版保存在程序目录下的 `data/desktop.json`。账号保存与本实例的数据边界见 [desktop/README.md](desktop/README.md#账号和数据)。
- **运行形态**：本机使用原生桌面 App（`desktop/` + `um-gateway` `Role::Local`）。旧本机 `8000/8001` 网页控制台部署已退役并清理。`um-gateway` 内核仍保留 `Role::Cloud` 能力，作为共享 crate 供 `UM2API-Cloud` 使用；本仓库不再有云端部署路径。
- **凭据与运行数据不入库**：`data/`、`profile/`、`tmp/`、`output/`、`chat2api/token.json`、`chat2api/.edge-profile/` 都由根 `.gitignore` 覆盖。
- **验证**：Python 回归 `python -m unittest discover -s tests -p "test_*.py"`。Rust 全量测试用 `bash scripts/check-rust.sh`（串行，避开既有 login flake），真实 Edge 回归用 `bash scripts/check-rust.sh --edge`（`#[ignore]`，隔离 profile + loopback 夹具，不访问真实 UM）。
- **implement-spec 分派** 按本轮授权确定实现、评审与集成负责人。先读 `tdd`。并行时用 `Agent` 直接分派，不用 `CreateWorkflow`、`AmendWorkflow` 或 `ResumeWorkflowRun`。每票独立工作树和分支。先核对工作树、起点和允许改动的路径。单人任务可使用 `execution: single`。并行分派前另做一次只读试运行，核对实际模型和工具结果，见[并行任务的分工和验收](docs/agents/parallel-work.md)。
- **交付与集成** 执行者提交前处理钩子失败，交付时附 `git log --oneline -1`、`git rev-parse HEAD` 与 `git status --short` 的真实输出。总控用 `scripts/check_agent_work.py` 的 `delivery` 核对票枝尖端与文件范围，合入后用 `landed` 确认提交已在本轮指定的集成分支中。
- **等待 subagent**：总控用后台 `until` 循环或完成通知等待，不逐秒轮询 `git log`/`sleep`。
- **票枝测试范围**：桌面票枝先跑 `python scripts/check_desktop_clipboard.py`，通过后跑 `CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path desktop/Cargo.toml --lib --tests`；`bash scripts/check-rust.sh` 只在集成枝跑。改文件后跑 `python scripts/check_line_endings.py`，保持原行尾，不跑全仓格式化。

## 2. 导航

| 要做什么 | 读 |
|---|---|
| 领域词汇 | [GLOSSARY.md](GLOSSARY.md) |
| UM 登录 / headless / 人工接管 | [ADR 0002](docs/adr/0002-headless-first-um-login.md)；[验收记录](docs/headless-login-acceptance.md) |
| 本机登录现场证据（哪个驱动 / 拒绝文本） | [um-login-session-persistence.md](docs/um-login-session-persistence.md) §运行时证据 |
| 云端功能（已迁出） | 私有仓库 `UM2API-Cloud`；本仓库不再有云端部署与运维 |
| 进程监督边界 | [ADR 0013](docs/adr/0013-process-supervision-boundary.md) |
| 本机 8000 中断、近期报错汇总、8001 错配、发布产物核验 | [本机网关运维](docs/agents/local-gateway.md) |
| 桌面 App 构建/预览/安全重启 | [docs/agents/desktop-preview.md](docs/agents/desktop-preview.md)；[desktop/README.md](desktop/README.md) |
| 桌面 UI 评审偏好与评分口径 | [docs/agents/desktop-review.md](docs/agents/desktop-review.md) |
| 当前工作树与分支 | `git worktree list --porcelain`，按本轮任务核对路径、分支与 HEAD |
| 工作树与测试汇总、单人或并行预检、交付和集成核对 | [并行任务的分工和验收](docs/agents/parallel-work.md) |
| 提交前检查 | [scripts/check.sh](scripts/check.sh)；首次运行 `bash scripts/install-hooks.sh` |
| 桌面 UI 规则与测试隔离 | [CODING_STANDARDS.md](CODING_STANDARDS.md) §桌面 UI、§桌面测试；`python scripts/check_desktop_ui.py`、`python scripts/check_desktop_clipboard.py`、`python scripts/check_process_test_isolation.py` |
| 行尾与格式化 | `python scripts/check_line_endings.py`；只格式化本票文件，不跑全仓 `cargo fmt --all` |
| GitHub 红叉、按 SHA 查 CI、合入门禁 | [CI 排障](docs/agents/ci.md) |
| Review 判断规则 | [CODING_STANDARDS.md](CODING_STANDARDS.md) |
| 操作 issue | [docs/agents/issue-tracker.md](docs/agents/issue-tracker.md) |
| 查标签含义 | [docs/agents/triage-labels.md](docs/agents/triage-labels.md) |
| 领域文档消费规则 | [docs/agents/domain.md](docs/agents/domain.md) |

## 3. 端口与入口

| 端口 | 角色 | 代码默认 | Rust 目标 | 绑定 |
|---|---|---|---|---|
| 8000 | chat2api（UM；Rust） | 8000 | 8000 | 127.0.0.1 |
| 8001 | um-console 本机控制台（Rust；Python 回滚） | 8001（Python 回滚） | 8001 | 127.0.0.1 |
| 8002 | 云端控制台（已迁往 `UM2API-Cloud`） | — | — | — |
| 8003 | 云端分享网关（已迁往 `UM2API-Cloud`） | — | — | — |

`8000-8009` 是网关/控制台配对段：8000/8001 是本机对，8002/8003 曾是云端对（已迁出），8004–8009 预留。`7998/7999` 是桌面 App 的测试/本实例回环端口，不属于该配对段；网关 production 已显式允许这两个 local 端口。`8090-8099` 是控制台/管理段，`8300-8399` 是协议网关段。`8100-8119` 分享段已随云端功能迁出，本仓库不再使用。

本机 8000（入口 + worker 分进程）与 8001 的运行核验与发布见[本机网关运维](docs/agents/local-gateway.md）；本机当前端点契约以 [docs/rust-contract.md](docs/rust-contract.md)（§2.1 / §2.4 / §2.5）为准，Python 回滚闭包已退役（#90）。

**旧端口**：Rust 切换不保留旧 `8100`/`8096`/`18096`/`5901` 兼容别名。unit/CLI 改名决策见 [ADR 0001](docs/adr/0001-one-frontend-two-consoles-build-time-role.md) §端口配对；新增或迁移端口时同步本表，用 `check_port_bindings.py` 审计未登记监听。

## 4. 许可

第三方代码与字体的许可证保留在原目录。桌面端依赖 `gpui-kit`（Apache-2.0，Lucide 资产随 crate 提供），`desktop/` 不再 vendored 第三方 SVG 或字体。

云端侧许可（`web/LICENSE`、`web/public/fonts/`、`web/public/licenses/`）已随云端功能迁往 `UM2API-Cloud`。`THIRD_PARTY_NOTICES.md` 是许可核查历史记录，其中对已迁出路径的引用按历史原样保留，不作为当前构建闭包。

## Agent skills

### Issue tracker

本仓库的 issue 与 spec 使用 GitHub Issues（origin：`dacintliaoyuan/UM2API`），通过 `gh` CLI 读写。见 `docs/agents/issue-tracker.md`。

### Triage labels

五个处理状态使用默认名称：`needs-triage`、`needs-info`、`ready-for-agent`、`ready-for-human`、`wontfix`。见 `docs/agents/triage-labels.md`。

### Domain docs

单上下文：根 `GLOSSARY.md` + `docs/adr/`。见 `docs/agents/domain.md`。
