# 《移动互联系统》课程大作业 — 30 天两人开发工期表（历史归档）

> 已由 [21 天执行计划](./schedule_21days.md) 取代。以下分工、日期和验收承诺仅供对照。

> **项目定位**：跨端学习资料同步与手写笔记系统（解决 PC 课件繁琐导入平板手写软件 + 跨端公式与手写混排实时同步痛点）  
> **架构基线**：Rust Cargo Workspace (`shared-core` + Axum 后端 + Tauri 2.0 桌面端) + Vue 3 Web 端 + 原生自适应 Android 端（平板手写 + 手机阅读采集）  
> **协作规范**：详见同目录 [原协议 v1.0](./protocol_v1.md)

---

## 一、两人分工与协作边界

| 角色 | 核心负责模块 | 主力技术栈 |
| :--- | :--- | :--- |
| **成员 A**<br>（后端 + Web + 桌面端） | • `shared-core`（Loro 文档模型、导出器、WASM 构建）<br>• Rust Axum 后端（鉴权、配额、MinIO 直传、协调信令、WSS 同步、PDF/MD 导出）<br>• Vue 3 Web 端（受限 TipTap + KaTeX + PDF.js + Canvas）<br>• Tauri 2.0 桌面端（复用 Web 界面 + Rust 收件箱监听 + 本地加密直连服务） | Rust (Axum / SQLx / Tauri / Loro)、Vue 3、TypeScript、Docker (PG / Redis / MinIO / Nginx) |
| **成员 B**<br>（Android 全端） | • `shared-core` 的 Android `UniFFI` 绑定集成与测试<br>• 单 APK 自适应 UI（平板双栏手写工作台 + 手机单栏阅读/采集）<br>• 低延迟三层手写画布（`lowlatency` + `shared-core` 统一轮廓 + 压感防误触）<br>• 固定画布（`PdfRenderer` + 实用版套索 + 含公式 `TextBox`）<br>• 流式文档（扁平 7 块 AST + 字号缩放 + 公式/图片聚焦圈画）<br>• Room 离线缓存 + Ktor 加密 LAN P2P 直连/云端回退路由器 | Kotlin、Jetpack Compose、Material 3 Adaptive、`androidx.graphics.lowlatency`、Room、Ktor、UniFFI |

> **共同职责（Day 1 ~ Day 4）**：共同定稿并冻结 [原协议 v1.0](./protocol_v1.md)，共同完成 **Day 2 两小时跨端技术握手验证（Spike）**。

---

## 二、五大里程碑总览（周周有可运行交付）

| 里程碑 | 截止时间 | 硬性验收标准（可现场演示） |
| :--- | :---: | :--- |
| **Spike 检查点** | **Day 2 晚** | Web (`TipTap + loro-prosemirror`) 导出二进制 → Rust `shared-core` 解析 → Android `UniFFI` 成功读取并回写 |
| **M0：骨架冻结** | **Day 4 晚** | `protocol.md` 冻结、Docker 基础设施就绪、四端 Hello World 与接口联调通道跑通 |
| **M1：文件直传闭环** | **Day 11 晚** | **首次大联调**：PC/Web 拖入 100MB PDF 课件（秒传去重 + 配额校验）→ 平板端秒收并高清缩放打开 |
| **M2：实时协同闭环** | **Day 19 晚** | **二次大联调**：平板手写/改流式公式笔记，桌面与 Web 端毫秒级同步浮现（笔锋像素级一致），断网重连无冲突 |
| **M3：功能冻结** | **Day 25 晚** | **三次大联调**：套索拖拽、公式 `TextBox`、加密 LAN P2P 直连/5G 回退切换、PDF 与 MD+SVG 导出全部完成 |
| **M4：交付答辩** | **Day 30** | 压测排错完毕、线上 HTTPS/WSS 部署、产出签名 APK 与 Tauri 安装包、完成兜底录屏与答辩彩排 |

---

## 三、30 天分阶段详细排期

### 第 1 阶段（Day 1 ~ Day 4）：契约冻结、关键技术验证与骨架搭建

* **Day 1（环境与规范）**
  * [ ] **共同**：通读并确认 `protocol.md`（数据库 DDL、扁平 7 块 Schema、归一化坐标系、仿射矩阵顺序、REST/WS/P2P 接口）
  * [ ] **成员 A**：创建 Git Monorepo 与 Rust Cargo Workspace（`shared-core`、`backend`、`desktop/src-tauri`），编写 `docker-compose.yml` 启动 PostgreSQL 16 + Redis 7 + MinIO
  * [ ] **成员 B**：初始化 Android 项目（Kotlin + Compose + Material 3 Adaptive + Room + Ktor），配置 NDK 与 `UniFFI` 构建脚本
* **Day 2（关键 Spike 验证 — 决定成败的一天）**
  * [ ] **成员 A**：在 `shared-core` 编写最小 Loro 7 块模型 + `perfect-freehand` 轮廓原型；在 Vue 3 跑通 `TipTap（受限 Schema）+ loro-prosemirror + KaTeX` 导出 Loro 二进制
  * [ ] **成员 B**：用 `UniFFI` 将 `shared-core` 编译为 `.so` + Kotlin 绑定，在真机/模拟器上成功解析成员 A 导出的 Loro 字节流并打印出块列表
  * [ ] **验收**：2 小时握手跑通即锁定全套技术栈；若 `loro-prosemirror` 树映射遇阻，立即拍板用 `LoroMovableList` + TipTap 轻量适配器
* **Day 3 ~ Day 4（四端骨架与 M0 验收）**
  * [ ] **成员 A**：执行 PostgreSQL 建表迁移（SQLx）；搭建 Axum 基础路由与统一错误响应；初始化 Vue 3 路由框架与 Tauri 2.0 工程壳子
  * [ ] **成员 B**：搭好 Android 单 APK 自适应壳子（平板 `ListDetailPaneScaffold` 双栏布局 / 手机底栏单栏布局），建好 Room 本地实体表

---

### 第 2 阶段（Day 5 ~ Day 11）：账号配额、大文件分片直传与 PDF 高清阅读闭环

* **Day 5 ~ Day 7（认证、配额与大文件秒传/直传）**
  * [ ] **成员 A**：
    * 实现 JWT 注册/登录/刷新与多设备绑定接口
    * 实现全局 `docId` 注册、目录树 CRUD 与回收站 API
    * 实现 MinIO 分片预签名直传（`init-upload` / `complete-upload`）、SHA-256 秒传去重、Redis 原子配额预扣与超时回滚、MinIO 24h 未完成分片自动清理策略
  * [ ] **成员 B**：
    * 实现 Android 登录鉴权、Token 持久化、文档目录树与 Room 离线元数据缓存
    * 实现大文件 SHA-256 流式计算、分片并发上传与断点续传下载器（显示进度条）
* **Day 8 ~ Day 10（PDF 高清渲染与 Web/桌面端文件管理）**
  * [ ] **成员 A**：
    * 完成 Web 端登录页、侧边目录树、拖拽上传组件（接入分片直传）、云空间配额条
    * 完成 Web 端 `PDF.js` 渲染器（按 `CropBox` 计算归一化尺寸，支持缩放与翻页）
    * 完成 Tauri 桌面端打包与系统托盘、本地「资料收件箱」单向文件夹监听（丢入 PDF/图片自动上传）
  * [ ] **成员 B**：
    * 基于 Android `PdfRenderer` 实现高清 PDF 分块缩放与流畅翻页视图（严格记录页面 `CropBox` 宽高比与旋转角）
    * 搭建 Android 端基础导航，实现点击任意 PDF 文档即下载并打开
* **Day 11（M1 首次大联调）**
  * [ ] **共同联调**：从 Tauri 桌面端拖入一份 100MB 课件 PDF（或丢进收件箱）→ 验证秒传/分片直传与配额扣除 → 平板端拉取列表并秒开高清缩放阅读；验证超配额拦截与中断上传回滚。

---

### 第 3 阶段（Day 12 ~ Day 19）：核心杀手锏 — 双文档编辑、手写引擎与实时协同

* **Day 12 ~ Day 15（核心同步网关 + 手写画布 + Typora 级编辑器）**
  * [ ] **成员 A**：
    * 在 Axum 实现 WebSocket 实时协同网关（房间管理、二进制 Loro 帧广播、增量落 PG、超 200 条增量自动调用 `shared-core` 压缩快照）
    * 在 `shared-core` 完善确定性 `perfect-freehand` 多边形轮廓生成与 2D 仿射变换，编译输出 WASM 给前端
    * 打磨 Web/Tauri **流式文档编辑器**（TipTap 受限 7 块 + Markdown 快捷键 `# `/`$$`/`**` + KaTeX 实时预览 + 左侧大纲 TOC + `Ctrl+V` 截图自动传 MinIO）
  * [ ] **成员 B**：
    * 实现 Android **三层低延迟手写画布**（`androidx.graphics.lowlatency` 前缓冲 + `motionprediction` + `shared-core` 统一轮廓填充）：钢笔、荧光笔、橡皮擦、撤销/重做、压感与 `TOOL_TYPE_STYLUS` 防误触
    * 将手写画布叠加到 `PdfRenderer` 上（实现固定画布 PDF 批注与空白/网格手写本）
    * 接入 WebSocket 二进制客户端 + `shared-core` Loro 离线合并队列（断网手写落 Room，联网交换 Version Vector 自动合并）
* **Day 16 ~ Day 18（跨端笔迹还原 + Android 流式文档）**
  * [ ] **成员 A**：
    * 在 Web/Tauri 实现 HTML5 Canvas 笔迹渲染层（调用 WASM 轮廓 + `ctx.transform(a,b,c,d,tx,ty)` 矩阵还原，叠加在 `PDF.js` 与 `InkBlock` 上）
    * 在 TipTap 中注册自定义 `InkBlock` / `MathBlock` / `ImageBlock` NodeView，支持在桌面端实时看到平板手写落笔
  * [ ] **成员 B**：
    * 实现 Android **流式文档视图**（Compose `LazyColumn` 渲染扁平 7 块 AST）：段落编辑与文本高亮、双指调节全局阅读字号、离线 KaTeX 渲染 `MathBlock`
    * 实现 `InkBlock` 点击进入「聚焦手写模式」（支持 `1x~4x` 无极缩放与平移）
* **Day 19（M2 核心大联调）**
  * [ ] **共同联调**：
    * 场景 1：平板在 PDF 课件上压感手写，检查桌面/Web 端是否毫秒级同步浮现，**比对两端笔锋与坐标是否像素级一致**；
    * 场景 2：桌面端像 Typora 一样输入标题、段落、LaTeX 公式并插入 `InkBlock`，平板端实时接力手写推导；
    * 场景 3：平板开飞行模式离线手写 + 桌面同时修改同一篇流式文档，恢复联网验证 Loro 无冲突合并。

---

### 第 4 阶段（Day 20 ~ Day 25）：高光加分特性与功能冻结

* **Day 20 ~ Day 22（套索工具 + 含公式 `TextBox` + 导出引擎）**
  * [ ] **成员 A**：
    * 在 `shared-core` 实现 **Markdown 导出器**（块级 AST → 标准 `.md` + 自动渲染 `InkBlock` / 带批注公式为静态 `.svg` 打包 ZIP）
    * 在 Axum 异步导出服务实现 **PDF 矢量注入导出**（读 PG 最新 Loro 快照 + MinIO 原 PDF，用 `lopdf` 将笔迹闭合多边形与 `TextBox` 烘焙写入原 PDF）
    * Web/Tauri 固定画布增加 **含 KaTeX 公式的自由 `TextBox`** 与公式/图片块叠加批注预览；补齐公开分享链接页面与回收站界面
  * [ ] **成员 B**：
    * 实现 Android **实用版套索工具**：调用 `shared-core` AABB + 射线法整笔选中 → 三层画布选中层 GPU 矩阵流畅平移/等比缩放 → 批量改色/删除 → 松手打包单次 Loro 事务同步
    * 实现 Android 固定画布上的 **含公式 `TextBox`**（双击编辑、失焦 KaTeX 渲染、支持拖拽移动）及流式文档内 `MathBlock`/`ImageBlock` 聚焦叠加圈画
    * 完善手机端单栏形态下的快捷拍照/文字速记采集入口
* **Day 23 ~ Day 24（类 Tailscale 加密 LAN P2P 混合路由）**
  * [ ] **成员 A**：
    * 在 Axum 协调网关实现 `PEER_REGISTER` / `PEER_TOPOLOGY`（Redis TTL 缓存设备局域网 IP/端口 + 签发会话级 `ChaCha20-Poly1305` 对称密钥）
    * 在 Tauri Rust 内核起轻量本地加密直连服务（`/p2p/ping`、`/p2p/blob/{sha256}`、`/p2p/sync/{docId}`）与 150ms 智能选路 + 后台静默云冷备
  * [ ] **成员 B**：
    * 在 Android 集成 Ktor Embedded Server 本地加密直连端与 `TransportChannel` 路由器（同网 150ms 探测成功亮起 `⚡ LAN P2P 直连` 徽章，失败无缝切 `☁️ 云端中继`）
* **Day 25（M3 第三次大联调 + Feature Freeze）**
  * [ ] **共同联调**：全功能闭环验收（套索同步、公式 `TextBox`、导出带批注 PDF 与标准 `.md` 在 Typora 打开验证、同热点 P2P 极速秒传与切 5G 无缝回退），**今日起冻结新功能开发**。

---

### 第 5 阶段（Day 26 ~ Day 30）：压测排错、部署上线与答辩打磨

* **Day 26 ~ Day 27（联合 Bug Bash 与边界压测）**
  * [ ] **大文件与配额压测**：200MB PDF 分片上传中断恢复、单用户配额打满拦截、超时预扣回滚验证
  * [ ] **手写与同步压测**：单页 1500+ 笔画平板渲染帧率（目标 ≥ 60fps）、横竖屏切换坐标对齐、长时间断网重连快照恢复、内存泄漏排查
  * [ ] **导出核验**：导出的 PDF 在 Adobe / Chrome / 系统预览里矢量放大无锯齿；导出的 `.md` + `assets/*.svg` 在 Typora / VS Code 中完整显示
* **Day 28（生产部署与发行打包）**
  * [ ] **成员 A**：云服务器部署 Nginx（HTTPS/WSS 证书）+ Docker Compose 生产环境；构建 Windows/macOS Tauri 安装包
  * [ ] **成员 B**：清理调试日志，构建 Release 签名 Android APK，同时在真机平板与真机手机上安装复测
* **Day 29 ~ Day 30（文档、兜底视频与答辩彩排）**
  * [ ] **共同**：撰写课程设计报告（直接引用架构图 `docs/assets/system_architecture_v2_hd.png` 与 `docs/protocol.md` 协议设计）与答辩 PPT
  * [ ] **共同**：录制一段 3 分钟高清无剪辑**四端联动兜底演示视频**（防答辩现场校园网抽风）
  * [ ] **共同**：按剧本彩排现场演示（收件箱拖入 PDF → `⚡ LAN P2P` 2 秒传平板 → 平板手写+套索+公式 `TextBox` 实时同步电脑 → 切 5G 无缝回退云端 → 导出带批注 PDF 与 Typora 可读 `.md`）

---

## 四、防翻车优先级红线（柔性降级策略）

若第 4 阶段（Day 22 左右）出现进度滞后，严格按以下优先级保底，**绝不因 P2 拖垮 P0/P1**：

* **P0（底线必保，占比 60%）**：账号配额 + MinIO 分片秒传 + 双文档基础编辑 + 平板低延迟压感手写 + 四端 Loro 实时/离线同步 + 笔锋一致还原
* **P1（核心高分项，占比 30%）**：实用版套索（平移/缩放/改色/删）+ 加密 LAN P2P 局域网直连与云回退 + PDF 矢量导出 & Markdown(+SVG) 导出 + 含公式 `TextBox`
* **P2（弹性选做，时间不够直接砍，占比 10%）**：WebRTC 浏览器跨网 NAT 打洞、手机端复杂手写编辑（保留阅读与快捷采集即可）、`MathBlock` 叠加圈画（保留独立 `InkBlock` 即可）
