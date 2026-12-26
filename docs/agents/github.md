# GitHub 协作

使用 `gh` 操作 `dacintliaoyuan/UM2API`。用 `gh issue list --state open` 找现有事项，`gh issue view <编号> --json number,title,body,labels,comments` 核对范围、讨论和依赖。对外操作先取得授权。

| 标签 | 含义 |
|---|---|
| `needs-triage` | 等待维护者判断 |
| `needs-info` | 等待补充信息 |
| `ready-for-agent` | 规格完整，可独立执行 |
| `ready-for-human` | 需要人工处理 |
| `wontfix` | 不计划处理 |

子任务可用 `gh issue create --parent <编号>` 或 `gh issue edit <父编号> --add-sub-issue <子编号>` 关联。不支持子任务时在父项列清单，子项首行写 `Part of #编号`。阻塞依赖用 GitHub 原生关系或正文 `Blocked by` 记录。

Wayfinder 用 `wayfinder:map` 标记总任务，保留 Notes、Decisions-so-far、Fog。子项使用 `wayfinder:research`、`wayfinder:prototype`、`wayfinder:grilling` 或 `wayfinder:task`。按总任务顺序选无负责人、无开放阻塞的子项。领取后指派给执行者，完成后记录结论、关闭子项并更新父项指针。
