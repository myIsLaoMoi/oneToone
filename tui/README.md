# 文件快传 · 终端版

用键盘收发文件。客户端用 Rust 编写，终端界面使用 Ratatui 和 Crossterm，与 Windows 桌面端及安卓端共用传输核心。可以和网页、安卓或 Windows 客户端互传。请使用支持 UTF-8 的交互式终端，建议至少 80 列、24 行。

## 开始使用

解压后在终端运行 `./one-to-one-tui`，Windows PowerShell 使用 `.\one-to-one-tui.exe`。首次默认连接 `http://127.0.0.1:8791`，接收目录为启动时的工作目录。

1. 按 **S** 输入双方使用的服务器地址，Enter 保存。按 **T** 测试连接。跨设备时请填写对方可访问的地址。HTTP 下取件码和中转文件未经加密，建议使用 HTTPS。
2. **发送**时在首页按 **Enter** 选文件，也可以按 **V** 粘贴文件路径。浏览时输入文件名筛选，Enter 进入目录或添加文件，空格多选，Tab 返回清单。按 M 切换直连优先或服务器中转，Enter 开始发送。直连时保持双方在线，中转时等待上传完成。发送期间请勿修改源文件。
3. **接收**时在首页直接输入六位取件码，或按 **V** 粘贴分享链接。按 Enter 接收。如需更换目录，按 B 浏览后用空格选定当前目录，或按 D 输入路径。粘贴链接只提取取件码，服务器保持不变。Esc 回到发送页会保留已选文件。
4. 任务页显示当前阶段、进度、速度及文件清单。接收文件会先在临时目录中完成 SHA-256 校验，再保存到指定目录。已有同名文件会保留，新增文件自动编号。

## 启动参数

参数用于预填界面，按 Enter 才会开始传输。六位取件码或分享链接可以直接作为唯一的位置参数。如果存在同名文件，优先视为发送文件，用 `-r` 可明确指定接收。可一次传入多个文件，带空格的路径请加引号。

```sh
one-to-one-tui 012345
one-to-one-tui "https://example.org/#/receive?c=012345"
one-to-one-tui --server https://example.org "会议 记录.pdf" image.png
one-to-one-tui --relay archive.zip
one-to-one-tui --receive 012345 --output .
one-to-one-tui -r "https://example.org/#/receive?c=012345"
one-to-one-tui --help
```

## 键盘操作

| 页面 | 操作 |
| --- | --- |
| 通用 | Tab / Shift+Tab、左右键或 F1–F4 切页，Esc 返回，? 帮助，Q 或 Ctrl+C 退出 |
| 浏览 | 输入名称筛选。J 和 K 用于移动，按 / 后可输入以 j、k 开头的名称。Esc 清除筛选，Tab 完成选择，← 返回上级 |
| 文件清单 | ↑↓ 或 J/K 移动，Home / End 到首尾，PgUp / PgDn 翻页 |
| 发送 | Ctrl+O 或 B 浏览，A 输入路径，Del 移除，X 清空，M 切换模式 |
| 接收 | Backspace 删除一位，X 清空，D 修改目录，C 复制路径，O 打开目录 |
| 输入框 | 服务器和目录默认全选，直接输入替换。Home / End 和左右键局部修改，Ctrl+A 全选，Ctrl+U 清空，Esc 放弃修改 |
| 传输中 | C 复制取件码或接收路径，L 复制分享链接，Esc 停止，Q 停止并退出，Y 确认停止 |
| 完成后 | E 复制结果或完整错误，Enter 返回。失败或停止时保留原选择以便重试 |
| 记录 | ↑↓ 选记录，已上传的中转任务可按 C 或 L 再次复制取件码或链接，X 清空记录 |

无桌面环境时剪贴板和打开目录功能可能不可用，可手动输入取件码，或通过终端复制文本。在支持分段粘贴的终端中，发送页支持一次粘贴多行路径，每行一个文件。其他终端可先按 A 再粘贴单个路径。

同时运行一个任务。直连不可用时会自动中转，网络中断支持任务内重连续传。停止或退出后无法恢复进度，服务器上的中转文件按服务端保留期清理。记录只保留本次运行最近 30 项，分享链接请仅交给接收方。

F4 显示实际配置文件位置。交互修改会保存，命令行覆盖值仅本次生效。配置默认位于系统用户配置目录下的 `one-to-one-tui/settings.json`，无法创建时尝试程序旁的 `one-to-one-tui-data/settings.json`。

## 从源码构建和测试

在仓库的 `tui` 目录使用稳定版 Rust、Cargo 和本机 C 编译工具。

```sh
cargo build --release --locked
cargo test --release --locked -p one-to-one-tui -p client-common
cargo run --release --locked
```

本地联调会用随机回环端口、临时目录和仓库内 Rust 服务端测试直连、中转及取消。Windows PowerShell 示例：

```powershell
cargo build --locked --manifest-path ..\server-rs-rust\Cargo.toml
$env:TRANSFER_SERVER = (Resolve-Path ..\server-rs-rust\target\debug\one-to-one-server.exe).Path
cargo test --release --locked -p one-to-one-tui -p client-common -- --include-ignored --skip windows_storage_export
```

`windows_storage_export` 另需 Windows 允许测试进程通过 Storage API 访问测试目录。普通文件系统读写和传输测试不依赖该授权。
