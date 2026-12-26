# 待核实事项

只记录仍需补证的事项。复验时注明提交、环境、通过范围和证据，完成后移除。以下来自[候选版记录](https://github.com/dacintliaoyuan/UM2API/blob/ecbbce0eb2b222abe6291fca129611f67fc3cd47/docs/um2api-v1/rc2-validation.md)和[风险清单](https://github.com/dacintliaoyuan/UM2API/blob/ecbbce0eb2b222abe6291fca129611f67fc3cd47/docs/um2api-v1/risks.md)，不代表当前版本已知故障。

- [ ] 正式发布前在另一套干净的 Windows x64 上用实际安装包和便携包走完[发布验收](acceptance.md#发布)，核对两个文件的摘要。
- [ ] 跨 Windows 用户或换机复验便携数据。旧凭据无法使用时应提示重新登录，核对重新登录后可以正常调用。模拟凭据只覆盖失败分支。
- [ ] 在本人授权的真实登录中复验 Duo 等待计时和窗口前台表现，分别记录后台登录与主动浏览器登录。自动化回归不能证明用户实际看到的前台状态。
