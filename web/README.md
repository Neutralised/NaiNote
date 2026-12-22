# Web 与 Windows 客户端

在 `web/` 下使用 Node.js 22.13+、npm 和稳定版 Rust。首次运行先执行 `npm ci`。

| 目标 | 前置条件 | 命令 |
| --- | --- | --- |
| Web | `rustup target add wasm32-unknown-unknown` 和 `cargo install wasm-bindgen-cli --version 0.2.130 --locked` | `npm run dev` |
| 离线启动测试 | Microsoft Edge | `npm test`，或 `npm run build` 后运行 `npm run preview` |
| Windows | MSVC、Windows SDK、WebView2 | `npm run desktop`，构建可执行文件用 `npm run desktop:build` |

Web 和桌面开发服务共用 5173 端口，分别启动。Web 生产构建部署在 HTTPS 站点根目录或 localhost。浏览器按来源隔离 IndexedDB，切换端口会打开另一个本地库。Windows 使用独立的 SQLite 和私有文件目录。当前没有连接云端。
