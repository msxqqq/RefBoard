# RefBoard

RefBoard 是一款 Windows 参考板，可以在同一张画布上整理图片、GIF 和视频。你可以给素材分组、添加文字和手绘标注，也可以把窗口置顶，边创作边对照。

## 快速开始

1. 从 GitHub Releases 下载 Windows x64 压缩包，解压后运行 `RefBoard.exe`。如果系统缺少 [Microsoft Edge WebView2 运行时](https://developer.microsoft.com/microsoft-edge/webview2/)，请先安装。
2. 把图片或视频拖到画布上。按住鼠标中键拖动画布，按 `Ctrl+Space` 查看全貌。
3. 按 `Ctrl+S` 保存为 `.rboard` 场景，下次用 `Ctrl+L` 打开。需要分享静态图时，按 `Ctrl+E` 导出 PNG。

| 操作 | 快捷键 |
| --- | --- |
| 自动排列 | `Ctrl+P` |
| 添加注释 / 绘制 | `Ctrl+N` / `Ctrl+Shift+D` |
| 视频播放或暂停 / 上一帧 / 下一帧 | `K` / `,` / `.` |
| 窗口置顶 | `Ctrl+Shift+A` |
| 查看命令 | `Ctrl+Shift+P` |

部分媒体格式需要额外转码。可通过 `winget install --id Gyan.FFmpeg -e --scope user` 安装 FFmpeg，程序会在 `%LOCALAPPDATA%\Microsoft\WinGet\Links` 中查找它。

## 从源码构建

在 Windows x64 上安装稳定版 Rust（MSVC 工具链，支持 Rust 2024）、Visual Studio C++ 构建工具和 Windows SDK。在项目根目录运行：

```powershell
cargo test --locked
cargo build --release --locked
```

生成的 `target\release\RefBoard.exe` 已内嵌 `ui` 目录中的界面资源，无需另行安装 Node.js。
