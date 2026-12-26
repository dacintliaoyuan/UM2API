# 开发者文档

UM2API 在 Windows 用户会话中运行原生桌面应用和本机回环网关。普通用户从[安装和接入](../README.md)开始。

| 任务 | 入口 |
|---|---|
| 理解产品、术语与界面 | [产品](../PRODUCT.md) · [术语](../GLOSSARY.md) · [设计](../DESIGN.md) |
| 构建与调试 | [桌面](../desktop/README.md) · [Rust 内核](../rust/README.md) · [隔离预览](agents/desktop-preview.md) |
| 诊断网关和登录 | [本机排障](agents/local-gateway.md) · [流程图](local-um-flows.md) · [登录态](um-login-session-persistence.md) |
| 核对接口 | [网关契约](rust-contract.md) · [重试](invariants/retry.md) · [流式取消](invariants/stream-cancellation.md) |
| 评审与协作 | [编码标准](../CODING_STANDARDS.md) · [界面评审](agents/desktop-review.md) · [GitHub](agents/github.md) · [CI](agents/ci.md) |
| 验收与发布 | [验收标准](acceptance.md) · [待办](backlog.md) · [打包](../packaging/windows/README.md) · [许可](licensing.md) · [更新](invariants/update-install.md) |

## 本地验证

从仓库根运行。快速门禁与完整回归覆盖不同范围，桌面 crate 单独验证。

```powershell
.\scripts\check.ps1 --quick
python -m unittest discover -s tests -p "test_*.py"
bash scripts/check-rust.sh
```

Git Bash 可用 `bash scripts/check.sh --quick`。加测真实 Edge 隔离场景用 `bash scripts/check-rust.sh --edge`，不访问真实 UM。

使用 `python -X utf8 tools/measure.py <commit>` 可统计指定提交的有效代码行，需要 Pygments。明细写入本地 `tmp/um2api-phase1/`。

## 架构决策

- [ADR 0001　登录浏览器与按需交互](adr/0001-headless-first-um-login.md)
- [ADR 0002　按客户端协议返回网关错误](adr/0002-protocol-aware-error-contract.md)
- [ADR 0003　不对流式读取器设置独立并发上限](adr/0003-remove-stream-reader-cap.md)
- [ADR 0004　本机重新认证与人工接管](adr/0004-local-um-reauthentication-lifecycle.md)
- [ADR 0005　桌面实例的进程监督边界](adr/0005-process-supervision-boundary.md)
- [ADR 0006　桌面应用作为唯一本机控制界面](adr/0006-retire-local-web-console.md)
- [ADR 0007　GPUI Kit 与六页信息架构](adr/0007-desktop-gpui-kit-and-six-page-architecture.md)
- [ADR 0008　桌面版更换 UM 账号时先核验，退出登录只影响本实例](adr/0008-desktop-um-account-change-and-sign-out.md)
- [ADR 0009　桌面版仅在用户开启临时调试时记录模型请求和回答正文](adr/0009-desktop-temporary-content-capture.md)
- [ADR 0010　桌面版停止、重启和退出时默认等待在途请求完成](adr/0010-desktop-gateway-maintenance.md)
- [ADR 0011　云端功能迁往 UM2API-Cloud，源仓库保留 um-gateway 的 Cloud 角色能力](adr/0011-extract-cloud-to-um2api-cloud-and-keep-gateway-cloud-role.md)
- [ADR 0012　本机网关端口占用检查与推荐](adr/0012-desktop-port-selection.md)
