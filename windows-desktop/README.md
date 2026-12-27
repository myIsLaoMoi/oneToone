# 文件快传 · Windows

Windows x64 客户端使用 Tauri 2 和 WebView2。窗口内容、图标和样式随可执行文件一起编译，不需要启动网页前端。Rust 负责文件选择、传输任务、校验、重名处理和设置存储。传输协议与安卓共用 `../mobile-android/core`。

## 构建

需要 Windows 的 Rust MSVC 工具链、Visual Studio C++ 桌面开发工具和 WebView2 运行时。在本目录运行以下命令，无需安装 Node.js 或 Tauri CLI。

```powershell
cargo build --release --locked
.\target\release\one-to-one.exe
```

## 收发

1. 在「服务器设置」里填写与另一台设备相同的服务端地址，例如 `http://192.168.1.10:8791`。可以先测试连接。建议使用 HTTPS。HTTP 中转文件和取件码未经加密。
2. 发送时拖入文件，或按 Ctrl+O 多选文件。默认优先直连，无法直连时自动中转。对方暂时不在线时，选「服务器中转」并等待上传完成。传输结束前请保持源文件不变。
3. 接收时输入六位码，或粘贴网页分享链接。粘贴链接只提取取件码，不会切换服务器。检查保存目录后开始接收。临时文件在目标目录内，校验通过后自动保存，重名文件追加编号。
4. 同时只运行一项任务。可以最小化窗口继续传输。网络中断时支持任务内续传，退出应用后无法继续正在运行的任务。停止任务不会删除服务器上的文件。

设置保存在 `%LOCALAPPDATA%\icu.pokeking.transfer.desktop\settings.json`。应用数据目录不可写时会尝试使用程序旁的 `one-to-one-data`。接收默认使用系统下载目录，无法取得路径或写入失败时会尝试应用数据目录里的 `Downloads`。接收页显示实际保存位置。手动更改目录时会先检查写入权限，检查失败会保留原设置和取件码。记录只在本次运行期间保留，最多 30 条。

## 测试

本地联调测试使用独立临时目录、随机回环端口和仓库内 Rust 服务端，不使用外部 STUN。

```powershell
cargo build --locked --manifest-path ..\server-rs-rust\Cargo.toml
$env:TRANSFER_SERVER = (Resolve-Path ..\server-rs-rust\target\debug\one-to-one-server.exe).Path
cargo test --release --locked -p one-to-one -p client-common -- --include-ignored --skip windows_storage_export
```

文件传输和保存测试位于共享库 `../client-common`。单独运行 `windows_storage_export` 需要测试目录已获 Windows Storage API 访问授权。
