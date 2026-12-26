# Windows 发布许可核查

[第三方声明](../THIRD_PARTY_NOTICES.md)记录来源和历史边界。根 LICENSE 只覆盖有权按 MIT 发布的自有部分。按[打包说明](../packaging/windows/README.md)核对最终安装包和便携包，勿把本地缓存清单当成随包证据。

## 离线核查

在仓库根，使用锁文件和已准备好的 Cargo 缓存，输出到独立空目录。

```powershell
python -B tools/collect_rust_notices.py --output tmp/notices
cargo metadata --locked --offline --format-version 1 --manifest-path desktop/Cargo.toml --filter-platform x86_64-pc-windows-msvc
cargo tree --locked --offline -e normal --manifest-path desktop/Cargo.toml --target x86_64-pc-windows-msvc -p um-desktop --prefix none --format '{p}|{l}|{r}'
cargo tree --locked --offline -e normal --manifest-path rust/Cargo.toml --target x86_64-pc-windows-msvc -p um-gateway --prefix none --format '{p}|{l}|{r}'
```

按实际目标、包名与版本核对启用的依赖，区分本地包、proc-macro 和运行依赖。metadata 可能包含未启用依赖。复现历史统计须在[原核查版本](https://github.com/dacintliaoyuan/UM2API/blob/ecbbce0eb2b222abe6291fca129611f67fc3cd47/docs/um2api-v1/licensing.md)列明的提交上使用当时的目标集。

## 放行条件

- 严格收集命令成功，manifest.json 的 complete 为 true，无未解决问题。缺少缓存或原文时补齐证据再打包。核对 tools/rust_notices/manifest.json 中补录材料的来源、版本和摘要。
- [私有 mac 宏兼容包](../desktop/compat/mac/README.md)的许可只覆盖兼容包自身。单独检查字体、图标、运行库、非 Cargo 资源以及历史归属。
- 解包核对 ThirdParty.zip 中的清单、许可原文、根 LICENSE、第三方声明和字体声明。对权属不明的资源保留来源，核实分发权限后再发布。
