# Web 与 Windows 客户端

在 `web/` 下使用 Node.js 22.13+、pnpm 10 和稳定版 Rust。首次运行先执行 `pnpm install --frozen-lockfile`。

| 目标 | 前置条件 | 命令 |
| --- | --- | --- |
| Web | `rustup target add wasm32-unknown-unknown` 和 `cargo install wasm-bindgen-cli --version 0.2.130 --locked` | `pnpm run dev` |
| 离线启动测试 | Microsoft Edge | `pnpm test`，或 `pnpm run build` 后运行 `pnpm run preview` |
| Windows | MSVC、Windows SDK、WebView2 | `pnpm run desktop`，构建可执行文件用 `pnpm run desktop:build` |

Web 和桌面开发服务共用 5173 端口，分别启动。Web 生产构建部署在 HTTPS 站点根目录或 localhost。浏览器按来源隔离 IndexedDB，切换端口会打开另一个本地库。Windows 使用独立的 SQLite 和私有文件目录。当前没有连接云端。

## 本地保存与导入限制

- 空白笔记创建支持 1 至 100 页 A4 空白页；PDF 导入单文件上限为 200 MiB、单次最多 2000 页。
- 每次有效书写、擦除或历史变更追加一条 Loro 增量记录；距上次快照达到 128 次提交或累计增量达到 2 MiB 时，自动重写完整快照并清理已覆盖的增量日志。
