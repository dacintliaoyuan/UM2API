# Rust 本机网关

[workspace](Cargo.toml) 包含 [um-gateway](crates/gateway/)、[um-contract](crates/contract/) 和 [um-test-harness](crates/test-harness/)。桌面应用是[独立 crate](../desktop/README.md)。启动与端口约束见[网关契约](../docs/rust-contract.md)。

## 开发

从仓库根运行，隔离测试不要使用个人登录目录。

```powershell
cargo build --locked --manifest-path rust/Cargo.toml -p um-gateway
bash scripts/check-rust.sh
bash scripts/check-rust.sh --edge
```

最后一项需要本机 Edge。修改重试、取消或用量逻辑时对照[重试约束](../docs/invariants/retry.md)及[断开规则](../docs/invariants/stream-cancellation.md)。

## 契约快照

`tests/fixtures/rust_contract_rev1.json` 保留迁移时的接口样本，包含共享内核历史覆盖面，不能据此推断当前部署。更新网关文档后运行 `python tests/generate_rust_contract_fixture.py --docs-only`，确认仅文档哈希改变，再运行 `python -m unittest tests.test_rust_contract_fixture`。完整生成器依赖已退役的 Python 服务。冻结样本中 `too_many_concurrent_streams` 描述沿用当时的编号，对应现行 [ADR 0003](../docs/adr/0003-remove-stream-reader-cap.md)。
