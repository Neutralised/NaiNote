# NaiNote

《移动互联系统》课程项目，目标是让同一份课件和公式笔记在电脑、平板与手机间接力使用。仓库目前处于设计阶段。以下为两人 21 天的交付目标，各项能力以实际验收结果为准。

## 📋 从哪里开始

| 文档 | 用途 |
|---|---|
| [21 天开发计划](./docs/schedule_21days.md) | 每日分工、里程碑、降级条件和三分钟答辩剧本 |
| [技术协议 v2.0 草案](./docs/protocol.md) | D2 用真实样本冻结的接口、笔迹坐标、文件归属和同步规则 |
| [技术路线审阅](./docs/technical_review.md) | 原方案的 9 项阻塞风险、7 项工程风险及可复现的验收用例 |

## ✍️ 两条使用路径

- **课件批注**。电脑导入 PDF，平板下载后用压感笔批注。离线编辑先写入本机，恢复网络后补传。电脑和手机重新打开时能看到同一页的笔迹。
- **公式笔记**。电脑编写标题、段落和公式，插入独立手写块。平板补充推导，手机查看。正文和笔迹分别保存，重连时验证两类修改都在。

第 6 天验收课件传输，第 10 天验收离线恢复，第 13 天验收双文档与四端联动。通过后优先增加套索平移、删除和 Markdown + SVG 导出。局域网直连与公式文本框各有独立的替换方案。第 16 天冻结功能，余下五天用于回归、部署、打包与答辩。

## 🏗️ 本期架构

```mermaid
flowchart TB
    accTitle: NaiNote 多端同步与存储
    accDescr: Web 与 Windows 共用前端，平板与手机共用 Android 应用。两组客户端通过加密连接访问同一服务，文件与编辑日志分开存储。
    web["Web 浏览器"] --> vue["Vue 3 · PDF.js · IndexedDB"]
    desktop["Windows · Tauri 2"] --> vue
    tablet["Android 平板 · 手写"] --> android["Compose · PdfRenderer · Room"]
    phone["Android 手机 · 阅读"] --> android
    vue <-->|HTTPS / WSS| gateway["Nginx · TLS"]
    android <-->|HTTPS / WSS| gateway
    gateway <--> backend["Rust Axum · 鉴权与同步"]
    backend <--> database[("PostgreSQL · 归属与增量日志")]
    backend <--> files[("私有文件卷或 S3 兼容桶")]
    classDef client fill:#dbeafe,stroke:#2563eb,color:#1e3a5f
    classDef storage fill:#dcfce7,stroke:#16a34a,color:#14532d
    class vue,android client
    class database,files storage
```

图中为基础传输路径。若部署环境支持预签名直传，客户端可经授权直接上传到私有桶。同步优先验证 Rust `shared-core`、Loro、WASM 和 UniFFI 的跨端读写。若 D2 真机往返未通过，按协议统一切换到操作日志模式。两种实现只维护一种。

## 🗂️ 规划目录与历史设计

`docs/` 存放设计与验收资料。计划新增 `shared-core/`、`backend/`、`web/`、`desktop/`、`android/` 和 `deploy/`，分别用于共享逻辑、服务端、浏览器、桌面壳、移动端及部署配置。

[原 30 天排期](./docs/schedule_30days.md)、[原协议 v1.0 与 SQL 草案](./docs/protocol_v1.md) 和[全量架构图](./docs/assets/system_architecture_v2_hd.png) 保留供复盘及后续扩展。答辩时按实际构建更新本期图，区分已实现能力和后续计划。
