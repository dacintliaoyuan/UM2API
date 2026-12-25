# 云端功能迁往 UM2API-Cloud，源仓库保留 um-gateway 的 Cloud 角色能力

2026-12-25 决定将全部云端控制台（8002）、分享网关部署（8003）、broker、`web/`、`share/`、`cloud/`、`um-cloud-deploy/` 与云端专属 crate（`console`、`broker`、`store`、`ops`）迁往独立私有仓库 `UM2API-Cloud`（#214），本仓库只保留 Windows 桌面本机网关（`desktop/` + `um-gateway` 本机回环实例）。同时，**有意保留 `um-gateway` 内核中的 `Role::Cloud` 能力**，供 `UM2API-Cloud` 通过 git tag（基线 `v1.0.0`）直接复用，本仓库只删除云端部署路径、云端专属 crate/前端与云端门禁。

## Considered Options

- **连同 `um-gateway` 内的 `Role::Cloud` 一并删除**：能让源仓库更彻底地只剩本机逻辑，但 `UM2API-Cloud` 的 8003 分享网关通过 git 依赖引用本仓库的 `um-gateway`；删除 `Role::Cloud` 会永久切断新仓库后续升级共享内核的能力，迫使新仓库硬分叉整份网关代码。
- **将 `um-gateway` 整份复制进 `UM2API-Cloud` 并两处独立演进**：消除了跨仓依赖，但本机与云端共享协议转发、上游重试、认证恢复与流式处理逻辑，双份维护成本过高。

## Consequences

- 本仓库 Rust workspace 仅保留被两仓共用的共享 crate（`um-contract`、`um-gateway`、`um-test-harness`），桌面端 `desktop/` 保持独立 crate。
- `um-gateway` 内的 `Role::Cloud` 能力是有意保留的共享内核代码，不得被当作云端残留误删；本仓库不再保留任何云端部署脚本、systemd unit、云端前端构建或云端 CI 门禁。
- 现网 8002/8003 的停机、过渡与下线属于仓库外人工运维事项，独立跟踪，不阻塞本仓库桌面端演进。
