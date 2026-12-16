# NaiNote：《移动互联系统分析与设计》课程设计

## ✍️ 使用方式

- **文件批注**：电脑导入 PDF，平板下载后用压感笔批注。离线编辑先写入本机，恢复网络后补传。电脑和手机重新打开时能看到同一页的笔迹。
- **Markdown 笔记**：电脑编写标题、段落和公式，中间可以插入独立手写块。正文和笔迹分别保存。

## 🏗️ 架构

```mermaid
flowchart TB
    accTitle: NaiNote 多端同步与存储架构
    web["Web 浏览器"] --> vue["Vue 3 + PDF.js + IndexedDB"]
    desktop["Windows(Tauri 2)"] --> vue
    tablet["Android 平板：手写"] --> android["Compose + PdfRenderer + Room"]
    phone["Android 手机：浏览"] --> android
    vue <-->|HTTPS / WSS| gateway["Nginx + TLS"]
    android <-->|HTTPS / WSS| gateway
    gateway <--> backend["Rust Axum：鉴权与同步"]
    backend <--> database[("PostgreSQL：归属与增量日志")]
    backend <--> files[("S3 兼容桶")]
    classDef client fill:#dbeafe,stroke:#2563eb,color:#1e3a5f
    classDef storage fill:#dcfce7,stroke:#16a34a,color:#14532d
    class vue,android client
    class database,files storage
```

## 🗂️ 项目目录

|      目录      |      功能      |
| :------------: | :------------: |
|    `docs/`     |      文档      |
| `shared-core/` |    共享逻辑    |
|   `backend/`   |     服务端     |
|     `web/`     |     网页端     |
|   `desktop/`   |     桌面端     |
|   `android/`   | Android 移动端 |
|   `deploy/`    |    部署配置    |

