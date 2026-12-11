# NaiNote

**跨端学习资料同步与手写笔记系统**（《移动互联系统》课程项目）

NaiNote 旨在打通「PC 课件资料管理 / 公式笔记编写」与「平板压感手写批注 / 手机碎片化阅读」之间的割裂，提供一套涵盖 **Android（平板+手机自适应）+ 桌面端（Tauri 2.0）+ Web 端（Vue 3）+ 服务端后端（Rust Axum）** 的全端实时协同笔记系统。

---

## 核心特性

* **双文档模式（各司其职）**：
  * **流式笔记文档（Typora 级体验）**：采用受限 7 块扁平 AST，支持 Markdown 快捷键、KaTeX 实时公式预览、全局阅读字号缩放，以及公式块/图片块/手写块的聚焦无极缩放圈画；随时导出标准 `.md` + 静态 `.svg` 附件。
  * **固定画布 / PDF 笔记本（Notein 级体验）**：基于 PDF `CropBox` 归一化坐标，支持三层低延迟压感手写、防误触、实用版套索（仿射变换矩阵批量平移/缩放/改色/删除）以及**支持 KaTeX 公式渲染的自由 `TextBox` 批注**。
* **Rust `shared-core` 全端同构内核**：一套 Rust 核心库编译至 Axum 后端、Tauri 桌面端、Web（WASM）与 Android（UniFFI），统一 Loro CRDT 数据模型、`perfect-freehand` 确定性笔迹轮廓与矢量导出，确保四端笔锋与坐标像素级一致。
* **类 Tailscale 混合智能路由（控制面与数据面分离）**：协调网关下发在线设备局域网地址与临时 `ChaCha20-Poly1305` 会话密钥；同网 150ms 探测成功走**加密 LAN P2P 极速直连**（零云服务器流量 + 后台云冷备），异地/5G/离线自动无缝回退云端 WSS 与 MinIO。
* **大文件分片直传与配额管控**：支持 SHA-256 秒传去重、MinIO Presigned URL 分片直传（不占业务后端内存与带宽）、Redis 原子配额预扣回滚及 24h 孤儿分片自动清理。

---

## 系统架构

![NaiNote 系统架构图](./docs/assets/system_architecture_v2_hd.png)

---

## 技术栈总览

| 模块 | 技术选型 |
| :--- | :--- |
| **公共核心库 (`shared-core`)** | Rust · Loro CRDT · `perfect-freehand` · `lopdf` · `wasm-bindgen` · `UniFFI` |
| **服务端后端 (`backend`)** | Rust (Axum + SQLx) · PostgreSQL 16 · Redis 7 · MinIO · Nginx |
| **桌面端 (`desktop`)** | Tauri 2.0 (Rust + Vue 3) · 受限 TipTap + KaTeX · PDF.js · 收件箱单向监听 |
| **Web 端 (`web`)** | Vue 3 · TypeScript · Vite · `loro-prosemirror` · PDF.js · Canvas 2D |
| **Android 端 (`android`)** | Kotlin · Jetpack Compose · Material 3 Adaptive · `androidx.graphics.lowlatency` · `PdfRenderer` · Room · Ktor |

---

## 项目目录规划

```text
NaiNote/
├── docs/                           # 设计文档、工期表与架构图
│   ├── protocol.md                 # 第一阶段技术协议与接口规范（单一事实来源）
│   ├── schedule_30days.md          # 两人 30 天开发工期表与里程碑
│   └── assets/
│       └── system_architecture_v2_hd.png
├── shared-core/                    # [规划中] Rust 跨端公共内核 (Loro / 轮廓 / 套索 / 导出)
├── backend/                        # [规划中] Rust Axum 业务与协调信令后端
├── web/                            # [规划中] Vue 3 + TS Web 端
├── desktop/                        # [规划中] Tauri 2.0 桌面端
├── android/                        # [规划中] Kotlin + Compose 自适应 Android 端
└── deploy/                         # [规划中] Docker Compose 与 Nginx 配置
```

---

## 文档导航

* [技术协议规范 (`docs/protocol.md`)](./docs/protocol.md) — 坐标系、仿射矩阵、Loro Schema、PostgreSQL DDL、REST/WS/P2P 协议契约
* [30 天开发工期表 (`docs/schedule_30days.md`)](./docs/schedule_30days.md) — 两人并行分工、五阶段里程碑与防翻车降级红线
