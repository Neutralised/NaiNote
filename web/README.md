# Web 与 Windows 客户端

在 `web/` 下使用 Node.js 22.13+、pnpm 10 和稳定版 Rust。首次运行先执行 `pnpm install --frozen-lockfile`。

| 目标 | 前置条件 | 命令 |
| --- | --- | --- |
| Web | `rustup target add wasm32-unknown-unknown` 和 `cargo install wasm-bindgen-cli --version 0.2.130 --locked` | `pnpm run dev` |
| 离线启动测试 | Microsoft Edge | `pnpm test`，或 `pnpm run build` 后运行 `pnpm run preview` |
| Windows | MSVC、Windows SDK、WebView2 | `pnpm run desktop`，构建可执行文件用 `pnpm run desktop:build` |

Web 和桌面开发服务共用 5173 端口，分别启动。Web 生产构建部署在 HTTPS 站点根目录或 localhost。浏览器按来源隔离 IndexedDB，切换端口会打开另一个本地库。Windows 使用独立的 SQLite 和私有文件目录。点击侧栏底部的工作区即可注册、登录、切换或退出。登录后可在侧栏选择“复制本地笔记”，只有勾选的本地笔记会复制到账号。

点击侧栏的“新建文件夹”可创建多层目录。点击条目旁的移动按钮，在目标文件夹或根目录选择“移动到这里”。移动文件夹会一并移动子项，不需要先下载笔记。

移入回收站和恢复支持离线操作。登录后可在回收站联网核对范围并彻底删除。云端删除后若本机还有未同步内容，在回收站打开“本机恢复副本”，可通过顶部按钮另存为新笔记或确认丢弃。

客户端自动同步账号目录，也可点击“刷新目录”重试。换设备后，点开标题才下载正文。若创建端尚未上传，等它联网后再点开。未下载正文时，可以直接点侧栏标题旁的铅笔改名，离线修改会在联网后合并。

已缓存笔记支持离线编辑。笔迹、Markdown、页面和资源引用先保存到本机，再在后台同步。编辑器分别显示本机保存结果和云端进度，点击云端状态可重试。重启、恢复联网、返回前台或通知重连时，客户端会核对版本。组词和书写期间会暂缓合并远端修改。

账号工作区会独立于正文同步课件 PDF、图片和排版底图，打开笔记时按需下载，传输中断后可续传。缺件时保留占位、原稿和批注，已有笔迹的章节重新排版前会请求确认。

浏览器同源访问 `/api/v1` 和 WebSocket `/ws/v1`。开发服务器默认代理至 `http://127.0.0.1:3000`。用 `http://localhost:5173` 打开开发页面，确保服务端 `WEB_ORIGIN` 完全一致。生产站点需同源转发这两个路径，并为 `/ws/v1` 启用 WebSocket 升级。Windows 由 Rust 进程直连服务端，构建时用环境变量 `NAINOTE_API_ORIGIN` 指定 HTTPS 来源（不含 `/api/v1`），默认连接 `http://127.0.0.1:3000`。

登录后从侧栏打开“附件管理”，选择已下载正文的笔记，可一次下载全部附件。点击侧栏顶部的 NaiNote 关闭笔记后，可联网清理本机已同步附件缓存。其他笔记共用的文件会保留。云端空间单独显示已用、总额和上传预留，选择未使用附件后可核对受影响的隐藏引用，再确认释放。清理本机缓存不会释放云端空间。

登录后打开“云端导出”，选择已下载正文的笔记，导出 PDF 或 Markdown ZIP。重启后可在这里继续或放弃未确认的提交，也可以查看任务进度。放弃请求或移除本机记录不会取消云端任务。成品校验成功后，Web 通过浏览器下载，Windows 会显示系统下载目录中的保存路径。

## 同步验收

在隔离的测试环境启动后端，监听 `127.0.0.1:3000`，设置 `WEB_ORIGIN=http://127.0.0.1:5187` 和 `COOKIE_SECURE=false` 供本地 HTTP 测试使用。测试桶须按[直连下载](../docs/protocol.md#直连下载)为 `http://127.0.0.1:5187` 允许 GET 和 `Range` 请求头，暴露 `Content-Range` 响应头。设置 `NAINOTE_SYNC_TEST=1` 后运行 `pnpm test`，启用两个浏览器工作区的端到端测试。Windows 在仓库根目录执行 `cargo test -p nainote-desktop -- --include-ignored` 验证两个 SQLite 库间的按需下载、离线合并和变更通知。测试会创建随机账号。

验证桌面前端时，先在 `web/` 下运行 `pnpm run desktop:ui:build`，再设置 `NAINOTE_DESKTOP_TEST=1` 并运行 `pnpm exec playwright test`。测试使用桌面构建产物，模拟 Tauri IPC，检查组词时后台笔记能否独立更新，以及合并后长章节的阅读位置。

## 本地保存与导入限制

- 空白笔记创建支持 1 至 100 页 A4 空白页；PDF 导入单文件上限为 200 MiB、单次最多 2000 页。
- 每次有效书写、擦除或历史变更追加一条 Loro 增量记录；距上次快照达到 128 次提交或累计增量达到 2 MiB 时，自动重写完整快照并清理已覆盖的增量日志。
