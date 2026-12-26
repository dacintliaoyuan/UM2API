# 本机网关契约

桌面程序启动专属 `um-gateway` 子进程。开发构建的二进制名为 `um-gateway-candidate`，不能只根据文件名判断运行模式。入口见[参数解析](../rust/crates/gateway/src/main.rs)及[绑定检查](../rust/crates/gateway/src/config.rs)。

## 监听和身份

| 模式 | 绑定与约束 |
|---|---|
| 桌面生产实例 | `--mode production --desktop-instance --role local`，仅回环，默认 7999、隔离实例 7998。必须提供控制令牌文件，不允许分享配置 |
| 候选测试 | 回环端口 0，由系统选择临时端口。隔离目录和上游，避免读取生产状态 |
| 非桌面生产兼容入口 | 本机角色只允许 7998、7999、8000。共享内核的 Cloud 角色只允许 8002、8003，部署见[拆仓决定](adr/0011-extract-cloud-to-um2api-cloud-and-keep-gateway-cloud-role.md) |

桌面生产端口禁止 0、5173、5901、8090–8119、8300–8399 和 18096。绑定前校验失败即拒绝启动。8000–8009 按实际回环绑定判断，见[端口选择](adr/0012-desktop-port-selection.md)。端口号不能替代控制令牌或进程归属核验。

## 模型请求

1. 客户端使用总览显示的实际地址。用 `GET /v1/models` 获取可用模型，按客户端协议选择 `POST /v1/chat/completions`、`POST /v1/responses` 或 `POST /v1/messages`。模型标识和能力以实际目录及验证结果为准。
2. 网关区分网络不可达和明确认证拒绝。认证恢复共享轮次，请求独立受等待预算约束，见[登录流程](local-um-flows.md)。不能用网络错误推断登录失效。
3. 交付首段业务输出或提交不可逆协议终态前，按[错误契约](adr/0002-protocol-aware-error-contract.md)判定可否重试，一旦越过该边界不得拼接另一轮回答。已断开的请求按[取消规则](invariants/stream-cancellation.md)释放资源，实际消耗按[计量规则](invariants/retry.md)处理。
4. 普通诊断与账本不记录请求或回答正文。临时正文记录须由用户开启，控制令牌、上游凭据和授权头不得进入诊断导出。

## 维护

桌面通过受保护的控制通道管理本实例。等待维护时暂停新模型调用，保留在途响应。超时、取消和显式中断分别处理，见[维护决策](adr/0010-desktop-gateway-maintenance.md)。进程故障恢复不保证业务任务自动接续。

协议兼容检查见[Rust 验证与契约快照](../rust/README.md#契约快照)。
