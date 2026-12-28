# Web 与 Windows 客户端

在 `web/` 下使用 Node.js 22.13+、pnpm 10 和稳定版 Rust。首次运行先执行 `pnpm install --frozen-lockfile`。

| 目标 | 前置条件 | 命令 |
| --- | --- | --- |
| Web | `rustup target add wasm32-unknown-unknown` 和 `cargo install wasm-bindgen-cli --version 0.2.130 --locked` | `pnpm run dev` |
| 离线启动测试 | Microsoft Edge | `pnpm test`，或 `pnpm run build` 后运行 `pnpm run preview` |
| Windows | MSVC、Windows SDK、WebView2 | `pnpm run desktop`，构建可执行文件用 `pnpm run desktop:build` |

Web 和桌面开发服务共用 5173 端口，分别启动。Web 生产构建部署在 HTTPS 站点根目录或 localhost。浏览器按来源隔离 IndexedDB，切换端口会打开另一个本地库。Windows 使用独立的 SQLite 和私有文件目录。点击侧栏底部的工作区即可注册、登录、切换或退出。登录不会自动上传旧笔记。当前联网功能限于账号和会话，笔记仍保存在各自的本机工作区。

浏览器同源访问 `/api/v1`。开发服务器默认代理至 `http://127.0.0.1:3000`。用 `http://localhost:5173` 打开开发页面，确保服务端 `WEB_ORIGIN` 完全一致。生产站点通过 HTTPS 同源转发该路径。Windows 由 Rust 进程直连服务端，构建时用环境变量 `NAINOTE_API_ORIGIN` 指定 HTTPS 来源（不含 `/api/v1`），默认连接 `http://127.0.0.1:3000`。

## 本地保存与导入限制

- 空白笔记创建支持 1 至 100 页 A4 空白页；PDF 导入单文件上限为 200 MiB、单次最多 2000 页。
- 每次有效书写、擦除或历史变更追加一条 Loro 增量记录；距上次快照达到 128 次提交或累计增量达到 2 MiB 时，自动重写完整快照并清理已覆盖的增量日志。
