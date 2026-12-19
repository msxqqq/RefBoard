# RefBoard

RefBoard 是一款 Windows **参考素材管理软件**。你可以把图片、视频、GIF、文档、网页链接和文字说明放在同一张画布上，按主题分组，边创作边对照。

[下载 Windows x64 免安装版](https://github.com/msxqqq/RefBoard/releases/latest) · [查看所有版本](https://github.com/msxqqq/RefBoard/releases)

## 快速开始

1. 下载名称以 `windows-x64.zip` 结尾的程序包，解压后运行 `RefBoard.exe`。如果系统缺少 [Microsoft Edge WebView2 运行时](https://developer.microsoft.com/microsoft-edge/webview2/)，请先安装。
2. 拖入素材，或右键选择「添加」。粘贴网址可创建链接卡片，粘贴文字可创建说明卡片。双击卡片可编辑，右键链接可打开网页。
3. 框选相关素材，按 `Ctrl+N` 添加注释框。双击标题改名，拖动标题移动整组。按 `Ctrl+P` 自动排列，嵌套的子组会分别紧密排列，注释框随内容缩放。「统一宽度」「统一高度」「统一尺寸」「统一面积」都会保持素材宽高比、不会拉伸图像；「统一尺寸」以第一个素材的宽高为目标框，其余素材等比缩放至框内。
4. 按 `Ctrl+S` 保存为 `.rboard` 场景。文件随场景打包，网页链接只保存地址和标题。再次打开场景时可直接取回内嵌文件。

## 从 PureRef 导入

打开 PureRef 2.x 的 `.pur` 文件时，文字注释会转换为 RefBoard 空注释框，保留原文和换行。富文本使用 RefBoard 的标题样式，注释内的图片仅保留已有的替代文字。框内默认没有成员，附近的图片不会自动入组。双击标题可以编辑，按住 `Ctrl` 用鼠标中键拖入素材即可分组。另存为 `.rboard` 后可继续编辑，原 `.pur` 文件保持不变。

标题过长时会按框宽自动换行，保留手动换行，导出 PNG 时使用同一套排版。改变框宽或组内素材尺寸会重新排版标题。标题不占用自动排列时的素材间距。

## 图像和视频预览

- 常用图片可直接预览，包括 PNG、JPEG、GIF、WebP、BMP、SVG 和 AVIF。TIFF、HEIC 等格式会尝试使用 Windows 图像解码器。
- 内置 TGA 和 PSD 预览。TGA 支持常见的真彩色、灰度及 RLE 压缩。PSD 读取文件中的合成图，支持常见的 RGB 和灰度文件。请在 Photoshop 保存时开启「最大兼容性」。不单独导入或编辑图层。
- MP4、WebM 等视频在 WebView2 支持相应编码时可以直接播放。遇到无法播放的 AVI、MOV、MKV、WMV、FLV、MPEG 等视频，会尝试用 FFmpeg 提取首帧；右键选择「用 FFmpeg 转换格式…」，先选择目标格式并确认后即可转换。
- EXR、JPEG 2000、JPEG XL、DDS 等扩展图片格式会尝试使用 FFmpeg。扩展格式预览的长边最多 4096 像素。解码失败或缺少所需组件时，文件仍能作为附件保存。预览不会替换原附件，使用「另存附件」可取回原文件。
- 多张高清 GIF 同时播放时，普通播放会改用后台生成并缓存的 360 像素宽、15 fps 低清循环代理，以大幅降低 CPU、GPU 与内存占用；放大查看、暂停、逐帧、倍速和非循环播放仍使用原始 GIF 精确解码。代理需要 FFmpeg，未安装时会自动回退为原图播放。导出和复制始终从原 GIF 取当前帧，不受代理分辨率影响。
- 首次播放多个高清 GIF 时，生成代理约需十余秒（运行期间先播放原图，代理就绪后自动切换）；之后命中磁盘缓存即可直接从低清代理起播。

## 大型画板

打开大画板时，RefBoard 优先显示画板和小尺寸预览。双击场景文件启动时，窗口初始化和场景读取会同时进行。打开 PureRef 2.x 场景通常直接按需读取原文件，打开期间可能阻止其他程序原地写入该文件。若已有程序持有写入句柄，RefBoard 会尝试使用临时副本。

首次指向或放大超大图片时，程序会优先读取相应画面，等预览加载完、操作暂停后才为关注过的图片生成高清分块。已有分块会复用。首次快速放到原图比例仍可能短暂等待。包含 64 项及以上的画板默认以静态首帧显示未设置播放状态的 GIF，选中后按 `K` 可以播放。

播放时会自动暂停离屏或最小化窗口中的 GIF 与视频解码；重新回到视野后，未选中的 GIF 会从头继续播放，选中的 GIF 和视频会从原位置恢复。对大量高清 GIF/视频的画板，概览播放只解码当前实际显示所需的像素。

本地预览存储在 `%LOCALAPPDATA%\RefBoard\Thumbnails-v1`。启动时会清理超出 768 MiB 的缩略图和中等分辨率预览。另有最多 4 GiB 的高清分块缓存（`.rbt`），其中可能包含原始分辨率的图像内容。磁盘剩余空间不足 6 GiB 时会跳过新分块的生成。关闭程序后可删除这个目录，原文件和画板不受影响。导出和另存附件仍使用源素材。

低清 GIF 播放代理存储在 `%LOCALAPPDATA%\RefBoard\GifProxy-v1`（最多 512 MiB），可随时删除；删除后会在下次播放时按需重建，不影响原文件和画板。

## 取回文件和分享画板

- **另存原文件**　右键图片、视频、GIF 或其他文件，选择「另存附件」。即使素材已编组，也能单独取回。画布上的裁剪、旋转和缩放不会改变另存的文件。视频和 GIF 保留完整内容。
- **查看其他文件**　没有预览的文件会显示类型、文件名和大小。双击文件卡片也可另存。
- **导出静态图**　按 `Ctrl+E` 导出整张画布，或按 `Ctrl+Shift+E` 导出所选内容，格式为 PNG。
- **复制与粘贴**　在 RefBoard 内 `Ctrl+C` / `Ctrl+V` 会复制原始素材（GIF 仍是动画、视频仍是视频、图片仍可缩放）；复制到其他程序或另一个 RefBoard 窗口时，系统剪贴板里是真实的素材文件（CF_HDROP），不再生成整体截图；纯文字卡片会复制为文字。素材临时文件位于 `%LOCALAPPDATA%\RefBoard\Clipboard`，7 天后自动清理。
- **兼容性**　旧版可能无法打开含新类型卡片的场景。与他人分享这类场景时，请使用 v0.1.4 或更新版本。

## 常用快捷键

| 操作 | 快捷键 |
| --- | --- |
| 添加任意文件 / 打开场景 | `Ctrl+O` / `Ctrl+L` |
| 添加网页链接 / 文字说明 | `Ctrl+Shift+K` / `Ctrl+Shift+N` |
| 粘贴 / 保存场景 | `Ctrl+V` / `Ctrl+S` |
| 拖入、移出注释组 | 按住 `Ctrl` 用鼠标中键拖动素材 |
| 添加注释框 / 手绘标注 | `Ctrl+N` / `Ctrl+Shift+D` |
| 编组 / 逐层取消编组 | `Ctrl+G` / `Ctrl+Shift+G` |
| 自动排列 / 查看全图 | `Ctrl+P` / `Ctrl+Space` |
| 播放或暂停 / 上一帧 / 下一帧 | `K` / `,` / `.` |
| 窗口置顶 / 命令面板 | `Ctrl+Shift+A` / `Ctrl+Shift+P` |

**调整注释分组**　按住 `Ctrl` 用中键拖动一项或多项素材，松手时加入高亮的注释框。移到另一组可以换组，拖到所有框外可以脱组。嵌套时优先选中内层框，也可以直接拖到目标组标题上。拖动时按 `Esc` 取消，松手后按 `Ctrl+Z` 同时撤销移动与分组变更。移出最后一项后会保留空注释框。

**播放速度**　点击视频或 GIF 播放条右侧的倍速按钮，选择 0.25× 到 2× 中的一档。点开菜单或点击空白处都不会改变速度。默认循环播放，仍可在右键菜单中切换循环。

按住鼠标中键拖动画布，滚轮缩放。扩展格式预览、媒体转码和视频逐帧定位需要 FFmpeg；如果同时安装了可用的 FFprobe，视频逐帧会优先使用它，否则自动用 FFmpeg 读取帧时间，即使 FFprobe 缺失或损坏也不会弹窗。「用 FFmpeg 转换格式」会优先使用 libx264；如果当前 FFmpeg 是精简版、缺少 libx264，会自动改用 Windows Media Foundation 的 h264_mf 编码器（H.264 + AAC），两者都不可用时才会给出安装完整版 FFmpeg 的提示。可选安装命令为 `winget install --id Gyan.FFmpeg -e --scope user`，程序会在 `%LOCALAPPDATA%\Microsoft\WinGet\Links` 和系统 PATH 中查找工具；也可用环境变量 `REFBOARD_FFMPEG` 指定 FFmpeg 路径。

**转换格式**　点击「用 FFmpeg 转换格式…」不会立刻开始转换：会先弹出格式选择框，列出当前 FFmpeg 实际可用的格式（例如视频的 MP4 / MOV / MKV / GIF 动图，以及编码器可用时的 WebM；图片的 PNG / JPEG / BMP，以及编码器可用时的 WebP），选中目标格式后点击「转换为 …」确认才开始，取消则不做任何事。转换结果会替换画板上的当前素材，原文件不受影响，可撤销。

## 从源码构建

在 Windows x64 上安装稳定版 Rust（MSVC 工具链，支持 Rust 2024）、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录执行以下命令。

```powershell
cargo test --release --locked
cargo build --release --locked
```

生成的 `target\release\RefBoard.exe` 已内嵌 `ui` 目录的界面资源，无需安装 Node.js，也不再需要旁边的 `WebView2Loader.dll`：WebView2 加载器已内嵌进 exe（首次运行时释放到 `%LOCALAPPDATA%\RefBoard\Runtime\WebView2Loader-0.39.1.dll`，仓库中的 `vendor/webview2-com-sys` 负责调用）。分发时只需复制这一个 `RefBoard.exe` 即可，目标机器只需安装系统级 WebView2 运行时。MSVC 与 GNU 工具链都适用。

完整性能改动、测试方法与优化前后数据见 [PERFORMANCE.md](PERFORMANCE.md)。

## 源码结构

| 功能 | 主要文件 |
| --- | --- |
| Windows 窗口、应用命令 | `src/main.rs`、`src/overlay.rs` |
| 场景读写、PureRef 导入与自动排列 | `src/scene.rs`、`src/pur.rs`、`src/scene/arrange.rs` |
| 原附件读取、视频分段加载 | `src/media.rs` |
| 图片解码、首帧预览和高清分块 | `src/preview.rs`、`src/preview/`、`ui/previews.js` |
| 画布交互、注释分组和文件卡片 | `ui/board.js`、`ui/frames.js`、`ui/cards.js` |
| 视频和 GIF 帧定位 | `ui/playback.js` |
| 场景、附件和排列测试 | `src/tests.rs` |
