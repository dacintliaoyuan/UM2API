# 本机 UM 流程

## 进程与请求

```mermaid
flowchart LR
    Desktop[桌面实例] -->|监督与控制| Gateway[本机回环网关]
    Client[客户端] -->|总览中的地址| Gateway
    Gateway -->|核验与模型请求| UM[UM 上游]
    Gateway -->|诊断与用量| Desktop
```

[网关契约](rust-contract.md)规定监听边界。客户端断开时按[取消规则](invariants/stream-cancellation.md)处理，已产生的用量独立入账。

## 登录与恢复

```mermaid
flowchart TD
    A[核验当前凭据] -->|有效| B[可用]
    A -->|连接失败| C[等待上游恢复]
    C -->|重新探测| A
    A -->|缺失或明确拒绝| D[检查自动登录条件与限额]
    D -->|允许| E[共享登录轮次]
    D -->|需用户操作| F[本人从桌面继续]
    F --> E
    E -->|需要批准| G[本人确认 Duo]
    G --> H[核验新凭据]
    E -->|无需批准| H
    H -->|成功| B
    H -->|取消或失败| I[显示原因，保留原有账号边界]
```

手动登录和自动恢复的窗口策略见[登录态复用](um-login-session-persistence.md)。单个请求停止等待不会结束共享登录。
