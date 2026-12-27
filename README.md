# 文件快传

两台设备之间直接传文件。优先点对点直连（文件不经服务器），直连不可用时自动改用服务器中转，两条路径都支持断线续传，并用 SHA-256 校验完整性。

- 网页版：浏览器打开即用，手机、电脑通用
- [终端版](tui/README.md)：Rust 全键盘界面，支持多选文件、取件码与分享链接、直连及中转
- [Windows 桌面端](windows-desktop/README.md)：支持拖放文件、选择接收目录和查看传输记录
- 安卓应用：Rust 传输核心 + Kotlin / Jetpack Compose 原生界面，支持前台服务和系统文件选择器
- 无需注册：靠 6 位验证码或分享链接建立一次传输

## 它怎么工作

```
发送方                          服务器                        接收方
  │ POST /api/transfers           │                              │
  │  {files:[{name,size,mime}]}   │                              │
  │← {code, token, sender_key}    │                              │
  │                               │  POST /api/transfers/join    │
  │                               │  {code} → {receiver_key}     │←
  │ WS /ws/{token}?role=sender    │  WS /ws/{token}?role=receiver│
  │─────────── 转发 SDP / ICE（几百字节）──────────────────────→│
  │                                                              │
  │══════════ DataChannel 直传文件字节（不经服务器）═════════════→│
  │                                                              │
  │  ✗ 直连失败或中途断开 → 重连续传 → 重试耗尽后转中继           │
  │ POST /api/transfers/{t}/chunk?key=&idx=&offset=   (4MB 分块追加)   │
  │                               │  GET /d/{t}/{idx}  (Range)   │←
```

关键点：

- **直连优先**。WebRTC DataChannel 在纯 HTTP 页面里也能用，所以不强制 HTTPS。
- **断线续传**。接收方记录已完整落盘的字节偏移，重连后上报，发送方从该偏移继续，半块丢弃。中继模式同理（按 4MB 对齐）。
- **完整性校验**。发送前在 Web Worker 里流式计算 SHA-256 提交给服务端，接收方算完比对，不一致标记失败。
- **对方离线也能取**。选「先传到服务器」时文件立即上传，接收方凭验证码随时下载。

## 目录结构

```
server-rs-rust/    Rust + Axum 后端
  src/main.rs         路由、静态资源、定期清理
  src/config.rs       环境变量
  src/store.rs        SQLite、分块落盘、配额统计
  src/schema.sql      兼容原后端的表结构
  src/transfers.rs    传输接口、限流、进度与校验值
  src/download.rs     流式下载、Range 和 HEAD
  src/signaling.rs    WebSocket 信令和连接替换
  src/tests.rs        HTTP 与 WebSocket 测试
server-python/     原 FastAPI 后端和回归测试，保留供回退

web-vue/           Vue 3 + Vite 前端
  src/lib/p2p.js        DataChannel 帧协议、流控、续传
  src/lib/relay.js      分块上传 / 下载
  src/lib/session.js    模式选择、降级、重连编排
  src/lib/hash.js       哈希 Worker 封装
  src/lib/hashWorker.js 流式 SHA-256
  src/components/       发送 / 接收 / 设置界面

tui/               Rust 终端客户端，使用 Ratatui 和 Crossterm
windows-desktop/   Windows 桌面客户端
client-common/     桌面和终端共用的任务、文件保存和连接测试
mobile-android/    原生安卓客户端
  core/               Rust 传输引擎、UniFFI 接口和测试
  android/            Kotlin 界面、文件访问和前台服务
deploy/            systemd 单元
```

## 本地运行

在仓库根目录打开两个终端。后端需要 Rust 稳定版、Cargo 和本机 C 编译器，构建时会编译随依赖提供的 SQLite。Windows 可使用 Visual Studio 的 C++ 桌面开发工具。

```bash
# 后端
cd server-rs-rust
cargo run --locked

# 前端（另开终端）
cd web-vue
npm install
npm run dev          # 5173，/api、/d、/ws 自动代理到 8791
```

生产环境用 `npm run build` 生成 `web/dist`，由后端直接托管（见下方 `WEB_DIR`）。

## 终端客户端

在仓库根目录运行 `cargo run --release --locked --manifest-path tui/Cargo.toml`。首次默认使用本机服务 `http://127.0.0.1:8791`。按 S 设置服务器，T 测试连接。首页按 Enter 选文件，直接输入六位码接收，按 V 粘贴路径或分享链接，按 ? 查看快捷键。

也可在启动时传入文件或取件码，例如 `one-to-one-tui --relay "报告.pdf"` 或 `one-to-one-tui 012345`。确认后按 Enter 开始。详见[终端版使用和测试说明](tui/README.md)。

## 测试

```bash
cd server-rs-rust
cargo test --locked
```

覆盖：创建/加入、验证码复用与限流、密钥作用域、偏移连续性、续传截断旧字节、文件大小与数量上限、配额、Range 请求（206 与 Content-Range）、转中继、进度上报、删除权限、文件名路径穿越、WebSocket 信令转发。

## 配置

环境变量在 `server-rs/src/config.rs` 中读取。下表的默认目录以从仓库根目录或 `server-rs` 启动为准。

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `HOST` | `0.0.0.0` | 监听地址，仅本机使用时设为 `127.0.0.1` |
| `PORT` | `8791` | 监听端口 |
| `DATA_DIR` | `server/data` | 数据库与文件存放目录 |
| `WEB_DIR` | `web/dist` | 前端构建产物目录 |
| `MAX_FILE_SIZE` | 2GB | 单文件上限 |
| `MAX_FILES` | 20 | 单次传输文件数上限 |
| `QUOTA_BYTES` | 10GB | 服务器总存储配额 |
| `CODE_TTL_MIN` | 30 | 用于返回兼容字段 `code_expires_at`，验证码在整个保留期内有效且唯一 |
| `RETENTION_HOURS` | 24 | 文件保留时长，到期自动清理 |
| `CLEANUP_INTERVAL_SEC` | 300 | 清理任务间隔 |
| `JOIN_LIMIT_PER_MIN` | 10 | 每 IP 每分钟验证码尝试上限 |
| `JOIN_LIMIT_PER_HOUR` | 60 | 每 IP 每小时上限 |
| `STUN_URLS` | Google / Cloudflare / QQ | 逗号分隔的 STUN 列表 |
| `P2P_TIMEOUT_MS` | 8000 | 直连建立超时 |
| `P2P_CHUNK_SIZE` | 16KB | 直连分片大小 |
| `RELAY_CHUNK_SIZE` | 4MB | 中继分块大小及单次上传请求体上限，按字节设置 |
| `CORS_ORIGINS` | `http://localhost` 等 | 网页跨域配置 |

## 部署

从 [Releases](https://github.com/myIsLaoMoi/oneToone/releases) 下载对应平台的部署包（均含 Rust 服务端、网页前端 `web/dist` 和 systemd 单元），解压到 `/root/fwq/transfer` 即可：

| 资产 | 适用 |
| --- | --- |
| `one-to-one-server-ubuntu-20.04-x86_64.tar.gz` | Ubuntu 20.04 及之后（glibc ≥ 2.31） |
| `one-to-one-server-debian-11-x86_64.tar.gz` | Debian 11 及之后（glibc ≥ 2.31） |
| `one-to-one-server-centos-7-x86_64.tar.gz` | CentOS 7 及之后（glibc ≥ 2.17） |
| `one-to-one-server-linux-musl-x86_64.tar.gz` | 静态链接，不依赖 glibc，任意 x86_64 Linux 通用兜底 |
| `one-to-one-server-windows-x86_64.zip` | Windows 服务端 |
| `one-to-one-windows-x86_64-<版本>.zip` | Windows 桌面客户端（Tauri，单 exe，需 WebView2） |
| `one-to-one-tui-windows-x86_64-<版本>.zip` | Windows 终端客户端 |
| `one-to-one-tui-linux-x86_64-<版本>.tar.gz` | Linux 终端客户端 |
| `one-to-one-tui-macos-arm64-<版本>.tar.gz` | Apple 芯片 Mac 终端客户端 |
| `one-to-one-web-<版本>.zip` | 仅网页前端静态文件（自行用 Nginx 等托管） |
| `one-to-one-android-<版本>.apk` | 安卓客户端（调试签名） |

```bash
mkdir -p /root/fwq/transfer
tar -xzf one-to-one-server-linux-x86_64.tar.gz -C /root/fwq/transfer
cp /root/fwq/transfer/deploy/transfer.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable transfer
systemctl restart transfer
```

也可以按下面的方式在服务器上自行编译。

从 Python 版切换时，先构建 Rust 服务。切换前停止旧进程，备份整个 `DATA_DIR`，确认服务单元中的目录和旧配置一致。Rust 直接读取 `transfer.db` 和 `files/<id>/<idx>.part`，启动时会清理过期传输。回退时先停止 Rust，再用原配置启动 Python。两个进程不能同时写同一数据目录。

```bash
# 服务器上
mkdir -p /root/fwq/transfer
# 上传 server-rs-rust/（排除 target/）、web/dist/、deploy/
cd /root/fwq/transfer/server-rs-rust
cargo build --release --locked

cp /root/fwq/transfer/deploy/transfer.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable transfer
systemctl restart transfer
```

示例 systemd 单元将内存上限设为 256 MB，数据目录设为 `/root/fwq/transfer/data`。服务使用单进程管理信令房间、限流和配额。反向代理部署时，只有来自本机回环地址的请求会读取 `X-Forwarded-For` 最右侧的 IP，请在代理上写入客户端地址。

## 安卓

原生客户端支持 Android 7.0 及以上。首次打开时填写手机可访问的服务器地址，例如 `http://192.168.1.10:8791`。手机上的 `localhost` 指向手机自身。建议使用 HTTPS。

在仓库根目录执行以下 PowerShell 命令。构建使用 JDK 17、Android SDK 35、Build Tools 35.0.0、NDK 27.2.12479018 和 Rust 稳定版。请设置 `JAVA_HOME`、`ANDROID_HOME` 并确保 Cargo 在 PATH 中。Gradle 使用腾讯镜像和阿里云 Maven 镜像，自动编译 Rust 动态库并生成 Kotlin 接口，无需 Node.js 或 Capacitor。

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
Set-Location mobile-android/android
.\gradlew.bat assembleDebug
```

产物为 `mobile-android/android/app/build/outputs/apk/debug/app-debug.apk`。默认包含 ARM64、ARMv7 和 x86_64 的优化版 Rust 库。仅调试 ARM64 时可追加 `-PrustAbis=arm64-v8a -PrustProfile=debug`。调试签名只用于测试。

发送方可选择直连优先或先上传到服务器。接收方输入同一服务器的六位取件码，校验通过后选择保存目录。系统文件选择器只授权所选文件或目录。单次仅运行一个传输任务，发送和接收均使用应用私有临时文件，导出时需要额外的存储空间。已校验且尚未导出的文件在重新打开应用时可以继续保存。网络中断可在当前任务内续传，进程被终止后正在传输的任务不会自动恢复。停止任务不会删除服务器上的中转文件。

分享链接指向网页版。若使用 Rust 后端直接托管网页，先在 `web-vue` 构建网页，再把 `WEB_DIR` 指向 `web-vue/dist` 的绝对路径。网页端的下载由浏览器处理，安卓端自行下载并校验。

### 安卓传输核心测试

在仓库根目录运行。联调测试会启动独立的本机服务，使用临时数据库，不连接外部 STUN 服务器。

```powershell
cargo build --locked --manifest-path server-rs-rust/Cargo.toml
$env:TRANSFER_SERVER = (Resolve-Path server-rs-rust/target/debug/one-to-one-server.exe).Path
cargo test --locked --manifest-path mobile-android/core/Cargo.toml -- --include-ignored
```

## 安全说明

- 文件原名只存数据库，磁盘上一律用 `<idx>.part`，从根上避免路径穿越。
- 发送方与接收方各有独立密钥，知道 token 也不能越权操作。
- 验证码按 IP 限流，防止穷举 6 位空间。
- 下载响应带 `X-Content-Type-Options: nosniff`，并按 RFC 5987 编码文件名。

**纯 HTTP 下中继路径的流量不加密**，可被中间人看到。P2P 路径自带 DTLS 加密，是安全的。若在意中继路径，可加一层 HTTPS 反向代理——前端无需改动。

## 已知限制

- 移动网络对称 NAT 下 P2P 成功率低（未配 TURN），此时会降级到中继；中继速度受服务器上行带宽限制。
- 中继下载交给浏览器下载器完成，因此页面上不显示下载进度条。
- 只支持单个接收方，验证码在保留期内有效且只对应一条传输。
