# 跨端学习资料同步与手写笔记系统 — 第一阶段技术协议规范（v1.0 历史归档）

> 本文保存原设计供复盘。当前开发以 [21 天协议](./protocol.md) 为准，请勿直接执行下方 DDL 或沿用旧鉴权方式。

> **适用范围**：本规范为成员 A（Rust Axum 后端 + Web + Tauri 桌面端）与成员 B（Android 平板/手机端）的**唯一接口与数据契约**。
> **冻结节点**：Day 4（M0）冻结；后续任何字段修改必须通过 Git PR 同步通知双方并递增小版本号。

---

## 1. 全局基础约定

| 规范项 | 统一约定 | 说明 |
| :--- | :--- | :--- |
| **全局 ID** | **UUIDv7**（小写带连字符 36 位字符串） | 天然按时间戳单调递增，数据库 B-Tree 索引友好 |
| **时间戳** | UTC 毫秒整数（`i64` / `BIGINT`） | 跨端统一使用毫秒，展示层再按本地时区格式化 |
| **文件哈希** | **SHA-256**（64 位小写 Hex） | 大文件秒传去重、内容寻址、P2P 校验唯一标识 |
| **字符编码** | UTF-8 | JSON 字段统一使用 `camelCase`，SQL 列名使用 `snake_case` |
| **统一错误响应** | `{"code": "QUOTA_EXCEEDED", "message": "...", "requestId": "..."}` | HTTP 状态码严格遵循 REST 语义（`400/401/403/404/409/413/429/500`） |

---

## 2. 坐标系、笔迹与 2D 仿射变换规范（四端像素级一致核心）

### 2.1 归一化坐标系（Normalized Coordinates）
所有端**严禁**持久化绝对屏幕像素（`px`/`dp`），一律按以下基准归一化至 `[0.0, 1.0] × [0.0, 1.0]`：
1. **PDF 固定画布**：以 PDF 页面 `CropBox` 应用其原始 `rotation ∈ {0, 90, 180, 270}` 后的可视矩形为基准，**左上角为 `(0.0, 0.0)`，右下角为 `(1.0, 1.0)`**。
2. **空白/网格固定画布与局部块（`InkBlock` / `MathBlock` / `ImageBlock`）**：记录显式宽高比 `aspectRatio = width / height`（如 A4 竖屏为 `0.7071`），同样以左上角 `(0.0, 0.0)`、右下角 `(1.0, 1.0)` 为基准。
3. **线条基准宽度**：`widthRatio = strokePx / canvasWidthPx`（例如在 1000px 宽画布下 4px 笔宽存为 `0.004`），随画布等比缩放，保证跨端粗细一致。

### 2.2 2D 仿射变换矩阵顺序（严格对齐 HTML5 Canvas 与 Skia）
所有可被套索/拖拽变换的对象（手写笔画、`TextBox`、贴图）均携带 6 元浮点数组：
```text
transform = [a, b, c, d, tx, ty]   // 默认单位矩阵: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
```
其坐标映射公式为（与 HTML5 `ctx.transform(a, b, c, d, tx, ty)` 完全一致，平移量 `tx, ty` 同样为归一化坐标）：
```text
x' = a * x + c * y + tx
y' = b * x + d * y + ty
```
> **Android Skia Matrix 映射注意**：Android `android.graphics.Matrix` 按行主序接收 9 个元素，转换时必须映射为：`[a, c, tx, b, d, ty, 0, 0, 1]`（注意 `b` 与 `c` 的位置！）。

### 2.3 原始采样点二进制编码 & 确定性笔迹轮廓算法
* **采样点二进制格式（`points_bin`）**：为减小存储与传输体积，原始采样点按小端序紧凑编码（不存 JSON 数组）：
  * 每点 12 字节：`[x: f32 LE][y: f32 LE][pressure: f32 LE]`，`pressure ∈ [0.0, 1.0]`（鼠标或无压感设备固定填 `0.5`）。
  * 写完落笔后 **`points_bin` 永不修改**；套索移动/缩放只更新轻量的 `transform` 矩阵。
* **确定性轮廓生成（唯一真源在 `shared-core`）**：
  * 全端统一调用 `shared-core` 的 `perfect-freehand` 轮廓生成函数，固定参数集：
    * **钢笔（`pen`）**：`thinning = 0.55, smoothing = 0.5, streamline = 0.5, simulatePressure = false, taperStart = 0.0, taperEnd = 0.0`
    * **荧光笔（`highlighter`）**：`thinning = 0.0, smoothing = 0.3, streamline = 0.6, alpha = 0.35`（半透明平头笔）
  * 输出归一化闭合多边形点列 `Vec<(f32, f32)>`，**Android Canvas、Web/Tauri Canvas、静态 SVG、PDF 导出全部只做纯多边形填充（Fill）**。

---

## 3. `shared-core` 数据模型与 Loro CRDT 文档 Schema

每个文档对应一个独立的 `LoroDoc`，按 `doc_type` 分为两种模式：

### 3.1 流式笔记文档（`doc_type = "FLOW"`）
内部包含两个根容器：
1. **`doc`（供 `TipTap + loro-prosemirror` 绑定的严格受限扁平 7 块树）**：
   * 仅允许以下 7 种顶层块节点（**严禁嵌套表格/引用/多层复杂块**）：
     1. `heading`: `{ level: 1 | 2 | 3 }` + 内联文本
     2. `paragraph`: 内联文本（仅允许 5 种内联 Mark：`bold`, `italic`, `code`, `highlight`, `inlineMath`）
     3. `bulletList` -> `listItem`: 最多 2 层缩进
     4. `codeBlock`: `{ language: String }` + 纯文本
     5. `mathBlock`: `{ blockId: UUIDv7, latex: String, overlayInkId: Option<UUIDv7> }`
     6. `imageBlock`: `{ blockId: UUIDv7, sha256: String, aspectRatio: f32, overlayInkId: Option<UUIDv7> }`
     7. `inkBlock`: `{ blockId: UUIDv7, aspectRatio: f32, inkLayerId: UUIDv7 }`
2. **`ink_layers`（`LoroMap<layerId, InkLayerMap>`）**：
   * 统一承载 `inkBlock.inkLayerId` 以及 `mathBlock`/`imageBlock` 的 `overlayInkId`，内部结构与固定画布的 `strokes` 完全一致！

### 3.2 固定画布 / PDF 笔记本（`doc_type = "FIXED"`）
内部包含两个根容器：
1. **`meta`（`LoroMap`）**：
   * `sourcePdfSha256`: `Option<String>`（空则为纯白/网格手写本）
   * `pageOrder`: `LoroMovableList<pageId>`（支持调序、插页、删页）
   * `pageMetas`: `LoroMap<pageId, { widthRatio: f32, heightRatio: f32, pdfPageIndex: Option<u32>, background: "pdf" | "blank" | "grid" | "lined" }>`
2. **`pages`（`LoroMap<pageId, PageMap>`）**：每页包含 3 个子容器：
   * `strokes`: `LoroMap<strokeId, StrokeMap>`
     * `points_bin: Bytes`（不可变）
     * `transform: [f32; 6]`（LWW）
     * `color: u32`（ARGB，如 `0xFF1E293B`，LWW）
     * `width_ratio: f32`（相对画布宽）
     * `brush: String`（`"pen" | "highlighter"`）
     * `z_index: i64`（落笔时间戳）
     * `deleted: bool`（软删除标记）
   * `text_boxes`: `LoroMap<itemId, TextBoxMap>`
     * `norm_x: f32`, `norm_y: f32`, `norm_w: f32`
     * `content: String`（支持普通文本 + `$...$` / `$$...$$` KaTeX 公式）
     * `font_size_ratio: f32`（相对画布宽，默认 `0.018`）
     * `color: u32`, `transform: [f32; 6]`, `deleted: bool`
   * `images`: `LoroMap<itemId, ImageItemMap>`
     * `sha256: String`, `norm_x: f32`, `norm_y: f32`, `norm_w: f32`, `norm_h: f32`, `transform: [f32; 6]`, `deleted: bool`

### 3.3 `shared-core` 跨端暴露接口（Rust / UniFFI / WASM 统一契约）

```rust
// shared-core/src/api.rs — 编译目标: Axum(原生) / Tauri(原生) / Web(WASM) / Android(UniFFI)

pub struct StrokeInput {
    pub stroke_id: String,
    pub brush: String,          // "pen" | "highlighter"
    pub color_argb: u32,
    pub width_ratio: f32,
    pub points_bin: Vec<u8>,    // 12B/point: [x:f32, y:f32, p:f32] LE
    pub transform: Vec<f32>,    // len == 6
}

pub struct PolygonOutline {
    pub flat_xy: Vec<f32>,      // [x0, y0, x1, y1, ...] 已归一化、待直接填充
}

pub trait SharedCoreApi {
    // 1. 笔迹轮廓生成（Android/Web/SVG/PDF 共用）
    fn generate_stroke_outline(
        points_bin: Vec<u8>,
        width_ratio: f32,
        brush: String,
    ) -> PolygonOutline;

    // 2. 实用版套索命中判定（AABB 预过滤 + 射线法 >= 50% 点落入即整笔选中）
    fn hit_test_lasso(
        lasso_flat_xy: Vec<f32>,
        strokes: Vec<StrokeInput>,
    ) -> Vec<String>; // 返回命中的 stroke_id 列表

    // 3. Loro 文档同步与状态合并
    fn doc_apply_update(doc_handle: u64, update_bytes: Vec<u8>) -> Result<(), String>;
    fn doc_export_updates_from(doc_handle: u64, remote_vv: Vec<u8>) -> Vec<u8>;
    fn doc_export_snapshot(doc_handle: u64) -> Vec<u8>;
    fn doc_version_vector(doc_handle: u64) -> Vec<u8>;

    // 4. 固定画布操作（批量套索事务，单次提交支持原子撤销）
    fn fixed_add_stroke(doc_handle: u64, page_id: String, stroke: StrokeInput) -> Vec<u8>;
    fn fixed_batch_transform_strokes(
        doc_handle: u64,
        page_id: String,
        stroke_ids: Vec<String>,
        delta_matrix: Vec<f32>, // 6-element affine delta
    ) -> Vec<u8>;
    fn fixed_batch_delete_strokes(doc_handle: u64, page_id: String, stroke_ids: Vec<String>) -> Vec<u8>;

    // 5. 流式文档块读取与编辑（供 Android Compose LazyColumn 1:1 映射）
    fn flow_get_blocks_json(doc_handle: u64) -> String;
    fn flow_upsert_block_json(doc_handle: u64, block_json: String) -> Vec<u8>;

    // 6. 静态 SVG 与标准 Markdown 导出
    fn render_ink_layer_to_svg(strokes: Vec<StrokeInput>, aspect_ratio: f32) -> String;
    fn export_flow_to_markdown_bundle(doc_handle: u64) -> String; // JSON: { markdown, assets: [{name, svg}] }
}
```

---

## 4. PostgreSQL 数据库表结构（DDL）

```sql
-- 1. 用户与存储配额表
CREATE TABLE users (
    id              UUID PRIMARY KEY,
    email           VARCHAR(128) UNIQUE NOT NULL,
    password_hash   TEXT NOT NULL,
    nickname        VARCHAR(64) NOT NULL,
    quota_bytes     BIGINT NOT NULL DEFAULT 2147483648, -- 默认 2GB
    used_bytes      BIGINT NOT NULL DEFAULT 0,
    created_at      BIGINT NOT NULL
);

-- 2. 多设备绑定表
CREATE TABLE devices (
    id              UUID PRIMARY KEY,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_name     VARCHAR(64) NOT NULL,
    platform        VARCHAR(16) NOT NULL, -- 'android_tablet' | 'android_phone' | 'desktop' | 'web'
    refresh_token_hash TEXT NOT NULL,
    last_seen_at    BIGINT NOT NULL,
    created_at      BIGINT NOT NULL
);
CREATE INDEX idx_devices_user ON devices(user_id);

-- 3. 全局内容寻址对象表（SHA-256 秒传去重）
CREATE TABLE blobs (
    sha256          CHAR(64) PRIMARY KEY,
    size_bytes      BIGINT NOT NULL,
    mime_type       VARCHAR(128) NOT NULL,
    storage_key     TEXT NOT NULL,        -- MinIO object key: blobs/{sha256[0:2]}/{sha256}
    ref_count       INT NOT NULL DEFAULT 1,
    created_at      BIGINT NOT NULL
);

-- 4. 分片上传会话表（支持断点续传、超时配额回滚与 24h GC）
CREATE TABLE upload_sessions (
    id              UUID PRIMARY KEY,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sha256          CHAR(64) NOT NULL,
    total_size      BIGINT NOT NULL,
    chunk_size      INT NOT NULL DEFAULT 5242880, -- 5MB
    total_chunks    INT NOT NULL,
    reserved_bytes  BIGINT NOT NULL,      -- 已在 Redis 预扣的字节数
    minio_upload_id TEXT NOT NULL,
    status          VARCHAR(16) NOT NULL, -- 'PENDING' | 'COMPLETED' | 'ABORTED' | 'EXPIRED'
    expires_at      BIGINT NOT NULL,      -- created_at + 24h
    created_at      BIGINT NOT NULL
);
CREATE INDEX idx_upload_sessions_expire ON upload_sessions(status, expires_at);

-- 5. 文档目录树与元数据表（先在控制面注册全局 doc_id 防 P2P 脑裂）
CREATE TABLE documents (
    id                  UUID PRIMARY KEY,
    user_id             UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id           UUID REFERENCES documents(id) ON DELETE SET NULL,
    title               VARCHAR(255) NOT NULL,
    is_folder           BOOLEAN NOT NULL DEFAULT FALSE,
    doc_type            VARCHAR(16),      -- 'FLOW' | 'FIXED' (文件夹为 NULL)
    source_pdf_sha256   CHAR(64) REFERENCES blobs(sha256),
    cloud_blob_ready    BOOLEAN NOT NULL DEFAULT TRUE, -- LAN P2P 直传后云冷备完成前为 FALSE
    share_token         VARCHAR(64) UNIQUE,
    share_expires_at    BIGINT,
    deleted_at          BIGINT,           -- 非 NULL 表示在回收站中
    updated_at          BIGINT NOT NULL,
    created_at          BIGINT NOT NULL
);
CREATE INDEX idx_docs_user_parent ON documents(user_id, parent_id, deleted_at);

-- 6. Loro 文档压缩快照表
CREATE TABLE doc_crdt_snapshots (
    doc_id          UUID PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
    snapshot_seq    BIGINT NOT NULL DEFAULT 0, -- 已合并进快照的最大 update seq
    version_vector  BYTEA NOT NULL,
    snapshot_bytes  BYTEA NOT NULL,
    updated_at      BIGINT NOT NULL
);

-- 7. Loro 文档增量日志表（Append-Only，超过 200 条触发后台压缩）
CREATE TABLE doc_crdt_updates (
    seq             BIGSERIAL PRIMARY KEY,
    doc_id          UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    device_id       UUID NOT NULL,
    update_bytes    BYTEA NOT NULL,
    created_at      BIGINT NOT NULL
);
CREATE INDEX idx_crdt_updates_doc_seq ON doc_crdt_updates(doc_id, seq);

-- 8. 异步导出任务表（PDF 矢量合成 / Markdown+SVG 打包）
CREATE TABLE export_jobs (
    id              UUID PRIMARY KEY,
    doc_id          UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    format          VARCHAR(16) NOT NULL, -- 'pdf' | 'markdown_zip'
    status          VARCHAR(16) NOT NULL, -- 'QUEUED' | 'PROCESSING' | 'DONE' | 'FAILED'
    result_key      TEXT,                 -- MinIO 导出成品 Key（带 24h TTL）
    error_message   TEXT,
    created_at      BIGINT NOT NULL,
    finished_at     BIGINT
);
```

---

## 5. Redis Key 命名与 TTL 规范

| Key 模式 | 数据类型 | TTL | 用途说明 |
| :--- | :--- | :--- | :--- |
| `auth:refresh:{deviceId}` | String | 30d | Refresh Token 哈希，登出或踢设备立即删除 |
| `quota:reserved:{userId}` | String (Int) | 24h | 当前正在进行中的分片上传预扣字节数（`INCRBY`/`DECRBY` 原子防并发超配额） |
| `presence:user:{userId}` | Hash | 60s（心跳刷新） | Field=`deviceId`，Value=JSON `{lanIps: string[], lanPort: number, platform: string, lastBeat: number}` |
| `p2p:key:{userId}` | String | 2h | 同账号当前会话的 32 字节 `ChaCha20-Poly1305` 对称加密密钥（Base64），供局域网直连端到端加密 |

---

## 6. RESTful API 接口契约（`/api/v1`）

### 6.1 鉴权与配额
* `POST /api/v1/auth/register` — 注册账号
* `POST /api/v1/auth/login` — 登录，返回 `{ accessToken, refreshToken, deviceId, user }`
* `POST /api/v1/auth/refresh` — 刷新 AccessToken
* `GET /api/v1/users/me/quota` — 查询 `{ quotaBytes, usedBytes, reservedBytes }`

### 6.2 大文件秒传与 MinIO 分片预签名直传
* `POST /api/v1/files/init-upload`
  * 请求：`{ sha256, fileName, totalSize, mimeType, chunkSize? }`
  * 校验：`usedBytes + reservedBytes + totalSize <= quotaBytes`（不满足返回 `413 QUOTA_EXCEEDED`）
  * 响应 A（**秒传命中**）：`{ instantHit: true, sha256 }`
  * 响应 B（**需分片直传**）：`{ instantHit: false, sessionId, chunkSize, totalChunks, presignedUrls: [{ partNumber, url }] }`（URL 有效期 1 小时）
* `POST /api/v1/files/complete-upload`
  * 请求：`{ sessionId, parts: [{ partNumber, etag }] }`
  * 后端通知 MinIO 合并分片 → 写 `blobs` → 扣减 `used_bytes`、释放 Redis `reservedBytes` → 若关联了 P2P 文档则将 `cloud_blob_ready` 置为 `true`
* `GET /api/v1/files/{sha256}/download-url` — 返回带 15 分钟有效期的 MinIO 预签名下载链接 `{ url, sizeBytes, mimeType }`

### 6.3 文档目录、分享与回收站
* `GET /api/v1/docs?parentId=&includeDeleted=` — 获取目录树列表
* `POST /api/v1/docs` — 新建文档/文件夹（**P2P 直传 PDF 前也先调此接口拿全局 `docId`**，请求 `{ title, parentId, isFolder, docType, sourcePdfSha256?, cloudBlobReady? }`）
* `PATCH /api/v1/docs/{docId}` — 重命名、移动父目录、移入/移出回收站
* `POST /api/v1/docs/{docId}/share` — 生成/关闭公开只读分享链接 `{ shareToken, expiresAt }`
* `GET /api/v1/shares/{shareToken}` — 无需登录获取公开分享文档快照与附件下载链接

### 6.4 异步矢量导出
* `POST /api/v1/docs/{docId}/export` — 请求 `{ format: "pdf" | "markdown_zip" }` → 返回 `{ jobId }`
* `GET /api/v1/exports/{jobId}` — 轮询（或走 WS 推送）获取 `{ status, downloadUrl? }`

---

## 7. WebSocket 控制面与实时同步协议

**连接地址**：`wss://{host}/ws/v1?token={accessToken}&deviceId={deviceId}`
**心跳机制**：客户端每 20 秒发 Ping，服务端 45 秒无响应断开并清理 `presence:user:{userId}`。

### 7.1 JSON 文本帧（控制面与协调面）
统一外层包：`{ "type": "<MSG_TYPE>", "payload": { ... } }`

| `type` | 方向 | `payload` 核心字段 | 说明 |
| :--- | :---: | :--- | :--- |
| `PEER_REGISTER` | C → S | `{ lanIps: ["192.168.x.x"], lanPort: 48291 }` | 上报本机局域网 IP 与本地直连监听端口 |
| `PEER_TOPOLOGY` | S → C | `{ peers: [{ deviceId, platform, lanIps, lanPort }], sessionKeyB64, keyExpiresAt }` | 下发同账号在线设备表 + 32B ChaCha20 会话密钥 |
| `DOC_JOIN` | C → S | `{ docId, versionVectorB64 }` | 加入文档协同房间，携带本地 Loro Version Vector |
| `DOC_LEAVE` | C → S | `{ docId }` | 离开文档协同房间 |
| `DOC_BLOB_READY` | S → C | `{ docId, sha256 }` | 通知其他端：某份经 P2P 先发的 PDF 已完成后台云冷备 |
| `EXPORT_DONE` | S → C | `{ jobId, docId, format, downloadUrl }` | 异步导出完成即时通知 |
| `WEBRTC_SIGNAL` | C ↔ S | `{ targetDeviceId, signalType, data }` | 预留 P2 进阶跨网 WebRTC 信令转发 |

### 7.2 二进制帧（数据面：零 Base64 膨胀）
用于高速传输 Loro 增量与快照，固定 25 字节大端序帧头：
```text
+---------------+-------------------+-------------------+------------------------+
| msgType (1B)  | docUuid (16B raw) | serverSeq (8B BE) | payloadBytes (N bytes) |
+---------------+-------------------+-------------------+------------------------+
```
* `msgType = 0x01`（`LORO_UPDATE`）：客户端发送时 `serverSeq = 0`；服务端落库分配自增 `seq` 后广播给房间内其他设备。
* `msgType = 0x02`（`LORO_SNAPSHOT`）：服务端响应 `DOC_JOIN` 时，若客户端缺失较多增量，先发快照帧再补发后续增量帧。
* `msgType = 0x03`（`SYNC_ACK`）：服务端向发送方确认已落库并回填分配到的 `serverSeq`（`payloadBytes` 为空）。

---

## 8. 加密 LAN P2P 直连与智能选路协议

### 8.1 应用层端到端加密格式（免动态局域网 IP 证书）
使用控制面通过 WSS 下发的 32 字节 `sessionKey` + **`ChaCha20-Poly1305`** 对所有局域网传输载荷加密：
```text
EncryptedFrame = [12B Random Nonce] || [Ciphertext] || [16B Poly1305 Auth Tag]
```

### 8.2 本地直连服务接口（Tauri Rust / Android Ktor 共用）
1. **150ms 快速探测**：
   * `GET http://{peerIp}:{peerPort}/p2p/ping?nonce={hex16}`
   * 请求头：`X-Peer-Auth: HMAC-SHA256(sessionKey, deviceId + ":" + nonce)`
   * 校验通过返回 `200 OK` `{ deviceId, pongNonce }`；**超时 150ms 或失败立刻判定该 IP 不可达**。
2. **局域网大文件加密直传**：
   * `POST http://{peerIp}:{peerPort}/p2p/blob/{sha256}`
   * 请求体：按 256KB 分帧的 `EncryptedFrame` 流（每帧前加 4 字节大端帧长）
   * 接收方解密写临时文件并校验 `SHA-256`，一致后立即入本地缓存通知 UI 秒开；发送方在后台异步走 `init-upload` 补传一份到 MinIO 完成云冷备。
3. **局域网实时笔迹直连（可选低延迟加速）**：
   * `WS ws://{peerIp}:{peerPort}/p2p/sync/{docId}?auth={hmac}`
   * 传输加密后的 Loro 二进制增量帧；收到/发出后每 2 秒批量同步一份给云端 `SyncGW` 确保持久化不丢数据。

### 8.3 智能选路状态机（`TransportChannel`）
* **触发探测**：收到 `PEER_TOPOLOGY` 或网络变化时，并行探测同账号所有在线设备的 `lanIps`，取最快响应者标记为 **`⚡ LAN_DIRECT`**。
* **自动回退**：任意一次直连请求超时/断连 → 立即切回 **`☁️ CLOUD_RELAY`**（走 WSS + MinIO），UI 徽章实时切换，并开启 30 秒退避后台重探。
