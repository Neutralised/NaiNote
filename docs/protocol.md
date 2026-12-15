# NaiNote 21 天版技术协议 v2.0 草案

本期接口以本文为准。[v1.0](./protocol_v1.md) 保留完整远期模型和原始 DDL。两版的同步帧、上传接口与存储语义不兼容。当前无已发布数据需要迁移。按[执行计划](./schedule_21days.md)在 D2 晚将选型结果、依赖锁文件、样本与协议一并冻结，后续破坏性变更升主版本并同步更新两端。

## 🧭 1. 实现边界

- 同账号多设备，单实例 Axum、PostgreSQL、HTTPS/WSS，文件存储选已验证的私有 S3 兼容桶或服务端私有卷。Redis、消息队列和 LAN 服务均非启动依赖。
- Web 与 Windows Tauri 共用 Vue 前端、PDF.js、Canvas 及持久化适配层。Android 使用 Compose、Room、Ktor 和 PdfRenderer。手机只读，平板写笔迹，电脑编辑正文。离线写入限已缓存并授权的文档。
- D2 只选一种 `syncMode`。首选 `loro`，用 Rust、Web 与 Android 真机往返确认容器、版本、二进制及独立写入者身份。Web 编辑器绑定与 Rust/WASM 不得各维护一份可写文档。若绑定失败改显式块列表。若跨端读写仍失败则全端选 `ops`，只承诺操作重放和正文版本冲突提示。两种模式共用下述消息格式、ID、几何和权限规则，拒绝混用。
- 资源 ID 用小写 UUIDv7，禁止据其推断跨设备先后。时间为 UTC 毫秒。JSON 使用 UTF-8、camelCase，JSON 中的 `seq` 和版本计数用十进制字符串传输。哈希为完整文件 SHA-256 小写十六进制。所有限值为本期初始配置，D2 写入样例，D18 以实测回归。

## 🔐 2. 身份和权限

所有 HTTP 路径以 `/api/v2` 开头。登录以外的业务请求带 `Authorization: Bearer <accessToken>`。课程环境只预置测试账号，服务端仅存加盐口令哈希和会话凭据摘要。登录限速，令牌、笔记正文、预签名链接不进访问日志。

| 路径 | 输入与响应 |
|---|---|
| `POST /auth/login` | `{email,password,platform,deviceName}` → `{accessToken,expiresAt,userId,deviceId,syncMode}`。会话到期重新登录，新会话不得改变待发编辑的标识 |
| `POST /auth/logout` | 撤销当前会话并关闭相应连接，返回 `204` |
| `GET /users/me/quota` | 返回 `{quotaBytes,usedBytes,reservedBytes}`，仅计算原始文件。笔记日志另设每文档大小上限 |
| `GET /docs` | 返回 `{items:[{docId,title,docType,updatedAt,headSeq}]}`，本期使用平铺列表 |
| `POST /docs` | `{docId,title,docType,blobId?,pages?}`。`FLOW` 无附件，`FIXED` 必须绑定本账号已验证的 PDF 和页面清单。相同 ID 同内容重试返回原结果 |
| `GET /docs/{docId}` | 获取元数据、`syncMode`、`schemaVersion`、`headSeq` 及固定文档的文件摘要与页面清单 |
| `GET /docs/{docId}/file` | 校验归属后返回文件流，或 `302` 到仅允许读取该对象的短期签名地址。不得按裸哈希签发链接 |

身份由会话推导。每次读写文档、附件、上传会话、加入房间、接收增量与导出均重新检查归属和有效状态。无权限资源统一 `404`，未登录 `401`，非法数据 `400`，冲突 `409`，容量不足或超限 `413`，限流 `429`。错误体为 `{code,message,requestId}`。Android 用系统密钥保护凭据，Web 访问令牌仅驻内存。缓存、待发队列按用户及文档隔离，退出时提示未发送数量，切换用户后不可展示或代发。

## 📦 3. 文件、配额和一致性

### 上传流程

1. `POST /uploads` 发送 `{requestId,sha256,totalSize,mimeType,fileName}`。按 `(userId,requestId)` 幂等，参数不同返回 `409`。仅对当前用户已验证的同一文件返回 `{instantHit:true,blobId}`。否则返回 `{instantHit:false,sessionId,mode,expiresAt}`。默认配额 2 GiB，单件上限 200 MiB，先验证正数、类型与大小。
2. `mode=stream` 时 `PUT /uploads/{sessionId}/body` 上传原始字节。服务端边写私有临时文件边限长和计算摘要，断流丢弃临时内容，重试整件。反代和应用的大小限制、缓冲与超时须配套。`mode=multipart` 仅在已有组件验证通过时启用，响应另含 `partSize,parts:[{partNumber,url}]`，分片从 1 开始，桶允许指定来源并暴露 ETag。
3. `GET /uploads/{sessionId}` 返回 `{status,expiresAt,uploadedParts?,blobId?}`。分片模式按服务端实际分片清单续传，`POST /uploads/{sessionId}/urls` 只续签本会话缺片。`POST /uploads/{sessionId}/complete` 在分片模式提交 `{parts:[{partNumber,etag}]}`，流式模式提交 `{}`。服务端校验对象大小、文件类型和整件 SHA-256，分片 ETag 仅用于合并。无法获得可信整件摘要时由后端流式读取复核。
4. 成功返回 `{blobId,sha256,sizeBytes}`，重复完成返回同一结果，校验中返回 `202` 供轮询。客户端再用 `POST /docs` 引用该文件。`DELETE /uploads/{sessionId}` 仅可取消未完成的待传会话。下载客户端写临时文件，校验成功后原子替换旧缓存。密码保护、损坏或超出资源限制的 PDF 显式报错。

### 最小持久化约束

| 记录 | 唯一性与约束 |
|---|---|
| `users`、`sessions` | `users.id` 主键，`0 <= used_bytes <= quota_bytes`。会话绑定用户、设备、到期和撤销状态 |
| `upload_sessions` | `id` 主键，唯一 `(user_id,request_id)`。保存输入摘要、预留字节、临时对象键、存储上传 ID、状态、过期时间和结果。命中去重也记结果，预留为零 |
| `blobs` | `id` 主键，唯一 `(user_id,sha256)` 和 `(user_id,id)`。保存校验后大小、私有对象键，禁止用户指定路径 |
| `documents` | `id` 主键，保存 `user_id,doc_type,head_seq,metadata`。复合外键 `(user_id,blob_id)` 引用所属文件。`FLOW` 不可绑定 PDF，`FIXED` 必须绑定，源页不可被覆盖 |
| `doc_updates` | 主键 `(doc_id,seq)`，唯一 `(doc_id,update_id)`。保存 `payload_hash,payload_bytes,device_id,created_at`，用户和设备取自会话 |
| `doc_snapshots` | 可选。主键 `(doc_id,through_seq)`，保存完整状态、编码版本与摘要。保留用于去重的原始记录 |

开始、结算与取消统一按用户行、会话行的顺序加锁。开始时在同一 PG 事务计算 `used + sum(待传和校验中的预留) + totalSize <= quota` 并创建预留。上传只写会话专属暂存键，完成开始时原子地从 `PENDING` 转 `VERIFYING` 并封存输入。传输与校验期间不持有数据库锁。

校验后在同一事务创建文件归属、仅对首次入库的文件增加 `used_bytes`、释放本次预留并转 `COMPLETED`。并发相同内容只产生一个有效对象。失败或取消转 `ABORTED`，24 小时未完成的待传会话转 `EXPIRED`，仅首次终态转换释放预留。后台巡检超时的 `VERIFYING`，按对象键复核后继续结算或回滚。清理未引用的暂存对象并中止分片，清理失败可重试。已完成但建文档失败时可凭同一请求结果重试建档，定期对账未关联文件。

## ✍️ 4. 文档和笔迹

### 四块与页面

`FLOW` 按 `blockId` 保持稳定身份和有序列表。`heading` 用 `level` 与 `text`，`paragraph` 用 `text`，`mathBlock` 用 `latex`，`inkBlock` 用 `layerId` 与正数 `aspectRatio`。块 ID 永不复用。平板只写已创建的图层，正文修改不得重建手写层。删除带未合并笔迹的块先保留孤立层并提示恢复。禁止任意 HTML，公式离线渲染且禁用受信任命令，失败回显源码。

`FIXED` 建档时由导入端从 PDF.js 生成 `pages:[{pageId,pdfPageIndex,viewBox,rotation,aspectRatio}]`。页索引从 0 起，`viewBox=[xMin,yMin,xMax,yMax]` 记录未旋转有效可视框，保留偏移，`rotation` 只取 0、90、180、270，宽高比取旋转后的显示尺寸。各端复用同一页 ID。校验页数、尺寸与实际方向，渲染器已应用的旋转不得重复应用。几何无法对齐时仅允许阅读并明确提示。

### 笔迹与变换

- `pageId` 或 `layerId` 标识绘制目标。每笔含 `strokeId,pointsBin,widthRatio,colorArgb,brush,transform,deleted,outlineVersion`。原始点和 ID 不可变。原始点按 `[x,y,pressure]` 三个小端 f32 编码，每点 12 字节，取值均在 `[0,1]`。拒绝非有限数、空笔、错位长度与过大载荷。无压力填 `0.5`，预测点只供预览。
- 点坐标以显示页左上为原点，向右、向下为正。输入先逆变换去掉滚动、留白、缩放及屏幕旋转。`widthRatio` 为基准笔宽除以同一坐标空间的页面宽度。设 `r=宽/高`，在 `(x,y/r)` 的等距空间生成轮廓，再将纵坐标乘 `r`，避免非方形页上圆点变椭圆。单点笔必须显示。
- 归一化变换 `[a,b,c,d,tx,ty]` 对应 `(a*x+c*y+tx,b*x+d*y+ty)`，默认单位矩阵。先变换再映射视口。直接处理屏幕点时使用 `V M V⁻¹`，其中 `V` 含页宽高和偏移。套索按当前可见位置命中，平移一次提交，删除标记优先于后续移动。
- 同一笔刷版本固定参数与测试点。`shared-core` 输入须包含宽高比。若共享轮廓无法构建，降级为同规格压感折线，记录实际算法。按稳定的 `strokeId` 字典序叠放，避免使用设备时钟决定层级。

## 🔄 5. 同步、重连与确认

连接 `wss://{host}/ws/v2`。浏览器握手校验 Origin 白名单，原生客户端同样必须鉴权。控制帧为 JSON `{type,payload}`。首帧 `AUTH {accessToken}`，5 秒内未验证则关闭，成功返回 `AUTH_OK {userId,deviceId,syncMode}`。每 20 秒应用层 `PING`，45 秒无响应重连。令牌到期后暂停上行并要求重新登录。限制未认证连接、消息频率、单帧与解码后大小。

| 消息 | 方向与含义 |
|---|---|
| `JOIN {docId,lastSeq,syncMode}` | 客户端上报本地已连续持久化的序号，首次为 `"0"`。无文档权限或模式不匹配时拒绝 |
| `UPDATE` | 双向二进制帧，客户端上行 `seq=0`。服务端提交后按序发给房间所有设备，含发送者 |
| `ACK {docId,updateId,seq}` | 只确认对应待发项已提交。可移出发送队列，不能据此跳过中间的下行更新 |
| `READY {docId,throughSeq}` | 服务端已补发至此位置，客户端核对连续性后继续发本地积压 |
| `ERROR {code,docId?,updateId?}` | 区分鉴权失败、缺依赖、版本冲突、格式错误和限流。保留未确认数据，禁止盲目无限重试 |

`UPDATE` 帧头为 `type(1B=0x01) + docId(16B) + updateId(16B) + seq(8B 大端)`，共 41 字节，随后是载荷。首版单帧上限 1 MiB，超限明确提示并保留本地草稿。只传编辑数据，文件走 HTTPS。

1. **本地先写**。Android 在一个 Room 事务、Web 与 Tauri 在一个 IndexedDB 事务内保存编辑和待发项。每次编辑生成一次 `updateId`，重试复用原 ID 与原字节。保留未按序回放的本地编辑，直到能从持久状态恢复。每文档按序发送。
2. **服务端提交**。先鉴权并校验帧长度，再串行锁定文档，查重后对新请求验证依赖和内容，在同一事务递增 `head_seq`、插入增量。重复 ID 且同摘要返回原 ACK，异内容返回冲突。只在提交后广播和确认。失败不得污染内存副本。客户端对重复下行按序号去重，发现缺口从最后连续位置重新加入。
3. **重连**。先订阅并暂存实时帧，读取当前水位 `H`，补发 `(lastSeq,H]`，发 `READY`，再按序交付 `>H` 的缓存帧。下行编辑与连续游标一起落盘。重启、丢 ACK、网络切换均走同一流程，待发编辑不能被远端状态覆盖。
4. **模式差异**。`loro` 载荷为锁定版本的增量，先在隔离副本导入并验证依赖及允许的容器。缺依赖先补同步，禁止误确认。`ops` 载荷为 UTF-8 JSON `{kind,targetId,body,baseRevision?}`，支持 `addStroke`、`deleteStroke`、`putBlock`，按需开启 `moveStrokes`。点字节在 JSON 中用 Base64。新增块按提交顺序追加，正文按块版本条件更新，冲突保留本地副本并提示选择，不覆盖远端。删除留墓碑。
5. **重建与导出**。本期允许从序号 0 重放全部日志，设置大小告警，超限明确拒绝并保留本地数据。启用快照后，恢复或导出固定水位 `H`，读取最近有效快照 `S ≤ H` 再应用 `(S,H]`。核验重放等价前不裁剪日志。导出前等本机待发清零，否则标注仅含已同步版本。

## 🧪 6. D2 与发布样例

D2 保存一页竖版、一页带裁剪偏移的旋转页、一份含中文、公式和手写块的文档，以及点 `(0.25,0.75,0.5)` 的小端字节 `0000803e0000403f0000003f`。比较重开后的块 ID、公式源码、笔画数、点数据与渲染位置。D10 增加重复帧、丢确认、乱序补发和进程重启，D17 增加越权及并发配额用例。通过条件见[审阅与验收表](./technical_review.md)。
