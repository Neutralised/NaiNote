# NaiNote：多端手写与 Markdown 笔记——《移动互联系统分析与设计》课程设计

NaiNote 面向一个人在电脑、平板和手机上长期使用同一套笔记的场景。

在电脑上导入 PDF 课件，在两页之间插入 Markdown 章节，写下公式和代码。上课时，平板可以离线圈画课件，也可以在两个段落之间插入手写块推导公式。手机上正文随屏幕宽度换行，推导图保持比例。

手写支持压感笔刷、荧光笔、几何校正、整笔和局部擦除、套索变换、跨页复制与整页旋转。页面与章节可以混排、重排和跨文档复制。笔记可以导出为带书签的 PDF 或附带图片和 SVG 的 Markdown 资源包。

**先保存到本机，联网后自动合并。** 两台设备可以同时改同一段文字、在同一页落笔。大文件还在上传时，其他设备已经可以阅读文字、继续批注。

一端删页，另一端还在那一页上写，合并后的页面可以从笔记的“已删除内容”中取回。若云端已彻底删除整篇笔记，旧设备会为尚未上传的编辑保留本机恢复副本。

## 系统架构

```mermaid
flowchart TB
    subgraph Clients["客户端 · 各端独立保存本地副本"]
        Web["网页端 · Vue 3<br/>WebAssembly<br/>IndexedDB"]
        Desktop["Windows 桌面端<br/>Vue 3 · Tauri 2<br/>SQLite 与本地文件"]
        Android["Android 端<br/>Kotlin · Compose<br/>SQLite 与本地文件"]
        Core["共享 Rust 核心<br/>编辑与几何计算<br/>副本合并"]
        Web --- Core
        Desktop --- Core
        Android --- Core
    end

    Clients <-->|"HTTPS · 同步与上传"| API["Nginx → Rust 服务<br/>Axum 请求处理<br/>Tokio 后台任务"]
    API -->|"WSS · 变更通知"| Clients
    API --- DB["PostgreSQL 18<br/>工作区与笔记副本<br/>资源索引与任务"]
    API <-->|"写入与校验"| Files["私有 S3 对象存储<br/>PDF 原件与图片<br/>导出文件"]
    Files -->|"原件与成品直连下载"| Clients
```

## 设计文档

初次阅读可以从“采样定理”笔记开始，看平板和电脑怎样交换修改，再看断网或进程重启时如何续传课件。[总体架构](./docs/architecture.md) → [一轮同步](./docs/protocol.md#一轮同步) → [上传中断示例](./docs/server_storage_format.md#中断与清理)

下列文档描述当前实现与目标设计。共享核心已经包含笔记副本层、客户端编辑会话和服务端所需的结构校验，服务端 MVP 已提供认证、同步、S3 资源管理和后台任务。[共享核心入口](./shared-core/src/lib.rs) · [服务端入口](./server/src/main.rs)

[云端导出](./docs/protocol.md#清理删除与导出)目前支持创建任务、冻结版本、保护原件、查询状态和下载成品。已接入 Markdown ZIP 和 PDF 生成器，导出含 Markdown 的笔记为 PDF 时需要[离线排版环境](./docs/export_format.md#云端-pdf-运行环境)。

| 想了解的问题 | 文档 |
| --- | --- |
| 一次编辑从落笔到其他设备可见，经过了哪些模块？ | [总体架构](./docs/architecture.md) |
| 目录、页面、段落和大纲如何组织？离线时各改了一半，合并后看到什么？ | [文档模型与编辑语义](./docs/data_model.md) |
| 为什么换设备后笔迹仍能对准 PDF？如何识别、擦除和移动图形？ | [手写与几何](./docs/ink_engine.md) |
| 断电后如何恢复？旧设备上的离线编辑如何保留？ | [客户端存储与故障恢复](./docs/client_storage_format.md) |
| 云端如何保存副本、校验上传、计算配额和回收附件？ | [服务端存储与数据生命周期](./docs/server_storage_format.md) |
| 两台设备怎样找出彼此缺少的操作？上传中断后如何继续？ | [同步与接口协议](./docs/protocol.md) |
| 如何把同一份笔记排成 PDF 或导出为 Markdown？ | [导出格式](./docs/export_format.md) |
