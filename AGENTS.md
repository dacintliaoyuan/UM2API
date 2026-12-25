# AGENTS.md

`UM2API` 的项目级入口。本文件只写本项目特有的事实与导航指针。

## 1. 项目特有事实

- **仓库边界**：本仓库只保留 Windows 桌面原生控制台（`desktop/`，二进制 `um-desktop`）与本机网关内核（`rust/`，`um-gateway`）。云端功能（控制台 8002、分享网关 8003、broker、`web/`、`share/` 等）已迁往私有仓库 `UM2API-Cloud`；`um-gateway` 内核保留 `Role::Cloud` 供其复用。
- **桌面 App**：独立 GPUI Kit crate（不在 `rust/` workspace 内），负责监督自己的回环网关实例（默认 `127.0.0.1:7999`，测试实例 `7998`）。安装版配置在 `%LOCALAPPDATA%\UM2API\desktop.json`，便携版在程序旁 `data/desktop.json`，边界详见 [desktop/README.md](desktop/README.md#账号和数据)。
- **敏感数据不入库**：`data/`、`profile/`、`tmp/`、`output/` 均由根 `.gitignore` 覆盖。
- **验证入口**：
  - 快速门禁：Windows `pwsh` 用 `.\scripts\check.ps1 --quick`（Unix/Git Bash 用 `bash scripts/check.sh --quick`），首次可用 `bash scripts/install-hooks.sh` 装钩子；
  - Python 回归：`python -m unittest discover -s tests -p "test_*.py"`；
  - Rust 全量测试：`bash scripts/check-rust.sh`（串行）；真实 Edge 隔离回归：`bash scripts/check-rust.sh --edge`（不访问真实 UM）；
  - 格式化：只对本票改动文件跑 `rustfmt --edition 2021`，不跑全仓 `cargo fmt --all`。

## 2. 导航

| 要做什么 | 读 |
|---|---|
| 领域词汇 | [GLOSSARY.md](GLOSSARY.md) |
| 编码规范、桌面 UI 规则、测试隔离与 Review 口径 | [CODING_STANDARDS.md](CODING_STANDARDS.md) |
| 桌面 App 构建、预览、安全重启与托盘验收 | [docs/agents/desktop-preview.md](docs/agents/desktop-preview.md)；[desktop/README.md](desktop/README.md) |
| 桌面 UI 评审偏好与视觉设计基线 | [docs/agents/desktop-review.md](docs/agents/desktop-review.md)；[DESIGN.md](DESIGN.md) |
| UM 登录 / headless / 人工接管与现场证据 | [ADR 0002](docs/adr/0002-headless-first-um-login.md)；[um-login-session-persistence.md](docs/um-login-session-persistence.md) |
| 进程监督边界与本机网关契约 | [ADR 0013](docs/adr/0013-process-supervision-boundary.md)；[docs/rust-contract.md](docs/rust-contract.md)；[本机网关运维](docs/agents/local-gateway.md) |
| Windows RC 打包、签名与发布 | [packaging/windows/README.md](packaging/windows/README.md) |
| GitHub 红叉、按 SHA 查 CI 与合入门禁 | [CI 排障](docs/agents/ci.md) |

## 3. 许可

第三方代码与字体的许可证保留在原目录；桌面端依赖 `gpui-kit`（Apache-2.0，Lucide 资产随 crate 提供），不再 vendored 第三方 SVG 或字体。`THIRD_PARTY_NOTICES.md` 保留历史许可核查记录。

## Agent skills

- **Issue tracker**：GitHub Issues（`dacintliaoyuan/UM2API`），通过 `gh` CLI 读写，见 [docs/agents/issue-tracker.md](docs/agents/issue-tracker.md)。
- **Triage labels**：`needs-triage`、`needs-info`、`ready-for-agent`、`ready-for-human`、`wontfix`，见 [docs/agents/triage-labels.md](docs/agents/triage-labels.md)。
- **Domain docs**：单上下文（根 `GLOSSARY.md` + `docs/adr/`），见 [docs/agents/domain.md](docs/agents/domain.md)。
