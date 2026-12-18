# RefBoard

RefBoard 是一款 Windows **参考素材管理软件**。你可以把图片、视频、GIF、文档、网页链接和文字说明放在同一张画布上，按主题分组，边创作边对照。

[下载 Windows x64 免安装版](https://github.com/msxqqq/RefBoard/releases/latest) · [查看所有版本](https://github.com/msxqqq/RefBoard/releases)

## 快速开始

1. 下载名称以 `windows-x64.zip` 结尾的程序包，解压后运行 `RefBoard.exe`。如果系统缺少 [Microsoft Edge WebView2 运行时](https://developer.microsoft.com/microsoft-edge/webview2/)，请先安装。
2. 拖入素材，或右键选择「添加」。粘贴网址可创建链接卡片，粘贴文字可创建说明卡片。双击卡片可编辑，右键链接可打开网页。
3. 框选相关素材，按 `Ctrl+N` 添加注释框。双击标题改名，拖动标题移动整组。按 `Ctrl+P` 自动排列，嵌套的子组会分别紧密排列，注释框随内容缩放。
4. 按 `Ctrl+S` 保存为 `.rboard` 场景。文件随场景打包，网页链接只保存地址和标题。再次打开场景时可直接取回内嵌文件。

## 取回文件和分享画板

- **另存原文件**　右键图片、视频、GIF 或其他文件，选择「另存附件」。即使素材已编组，也能单独取回。画布上的裁剪、旋转和缩放不会改变另存的文件。视频和 GIF 保留完整内容。
- **查看其他文件**　没有预览的文件会显示类型、文件名和大小。双击文件卡片也可另存。
- **导出静态图**　按 `Ctrl+E` 导出整张画布，或按 `Ctrl+Shift+E` 导出所选内容，格式为 PNG。
- **兼容性**　旧版可能无法打开含新类型卡片的场景。与他人分享这类场景时，请使用 v0.1.4 或更新版本。

## 常用快捷键

| 操作 | 快捷键 |
| --- | --- |
| 添加任意文件 / 打开场景 | `Ctrl+O` / `Ctrl+L` |
| 添加网页链接 / 文字说明 | `Ctrl+Shift+K` / `Ctrl+Shift+N` |
| 粘贴 / 保存场景 | `Ctrl+V` / `Ctrl+S` |
| 添加注释框 / 手绘标注 | `Ctrl+N` / `Ctrl+Shift+D` |
| 编组 / 逐层取消编组 | `Ctrl+G` / `Ctrl+Shift+G` |
| 自动排列 / 查看全图 | `Ctrl+P` / `Ctrl+Space` |
| 播放或暂停 / 上一帧 / 下一帧 | `K` / `,` / `.` |
| 窗口置顶 / 命令面板 | `Ctrl+Shift+A` / `Ctrl+Shift+P` |

按住鼠标中键拖动画布，滚轮缩放。部分媒体转码和视频逐帧定位需要 FFmpeg 和 FFprobe。可选安装命令为 `winget install --id Gyan.FFmpeg -e --scope user`，程序会在 `%LOCALAPPDATA%\Microsoft\WinGet\Links` 中查找工具。

## 从源码构建

在 Windows x64 上安装稳定版 Rust（MSVC 工具链，支持 Rust 2024）、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录执行以下命令。

```powershell
cargo test --release --locked
cargo build --release --locked
```

生成的 `target\release\RefBoard.exe` 已内嵌 `ui` 目录的界面资源，无需安装 Node.js。Rust 入口位于 `src/main.rs`，场景读写、排列和媒体处理分别位于 `src/scene.rs`、`src/scene/arrange.rs` 和 `src/media.rs`。
