# UM2API

本仓库交付 Windows 原生桌面应用 `desktop/` 与回环网关 `rust/`。桌面独立于 Rust workspace，只监督自己的实例。云端部署已迁往 UM2API-Cloud，保留共享内核的 `Role::Cloud`，见[拆仓边界](docs/adr/0011-extract-cloud-to-um2api-cloud-and-keep-gateway-cloud-role.md)。

## 开始工作

- 编码与评审先读[编码标准](CODING_STANDARDS.md)。使用[领域术语](GLOSSARY.md)，从[技术地图](docs/README.md)查对应 ADR 和验证入口。新方案与现有决定冲突时说明差异。
- 桌面预览先读[隔离与托盘验收](docs/agents/desktop-preview.md)，界面评审看[评审口径](docs/agents/desktop-review.md)和[设计规范](DESIGN.md)。账号与配置边界见[桌面说明](desktop/README.md#账号和数据)。
- 排查登录看[会话复用](docs/um-login-session-persistence.md)，排查进程看[本机网关](docs/agents/local-gateway.md)。不要操作其他实例。敏感数据、profile、日志和截图不得提交。
- GitHub Issues 与分诊标签见[协作约定](docs/agents/github.md)，检查失败按[CI 排障](docs/agents/ci.md)核对 SHA。Windows 打包见[发布说明](packaging/windows/README.md)。
- 提交前从仓库根运行 `.\scripts\check.ps1 --quick`，按[验证入口](docs/README.md#本地验证)补相关回归。只对本次修改的 Rust 文件使用 `rustfmt --edition 2021`，不做全仓格式化。
