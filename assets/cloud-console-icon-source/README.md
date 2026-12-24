# 云端控制台图标源图

`source.jpg` 是用户提供的原图，2048 × 1733，保留原始字节；`cutout.png` 是去除外部白底的透明版本，保留人物内部白色和署名。图标从透明版本等比导出，画布与网页样式不铺白底。

在仓库根运行：

```bash
python -B tools/build-cloud-icons.py
```

生成：

- `assets/UM云端控制台.ico`：多尺寸透明 ICO；`assets/UM云端控制台-transparent.ico` 是桌面使用的同内容副本，用独立路径避开旧白底图标缓存。
- `web/public/icons/cloud/` 与 `web/src/cloud/brand.ts`：**已随云端功能迁往 `UM2API-Cloud`**（2026-12-25，#214），本仓库不再生成。

**目录名保留历史叫法**：`assets/UM云端控制台.ico` 是**桌面 App 当前在用的图标**（`desktop/build.rs`、
`desktop/assets/app.rc`、`desktop/src/tray/badge.rs` 三处引用），本目录是它的源图，必须保留。
云端控制台曾共用同一套源图，云端侧资源迁出后不再由本仓库生成。

导出不启动服务，也不自动部署页面。源图 SHA256：`5cc9cb923806fc8c65b4fe8607b4052c9ec08ccbf0332b2f7cd17473bf4b006e`。
