# RefBoard 性能优化与修复报告（v0.1.16）

本次优化针对“同一画板内同时播放大量高清 GIF 与视频”时的卡顿、CPU/GPU 高占用和内存暴涨问题（基线 v0.1.11，随 v0.1.16 发布）。结论先说：在 6 核 i5-8400 + GTX 1060 3GB 上，30 个 1920×1080 / 24fps GIF 同时播放从 **2.7 fps 提升到 60 fps**，工作集从 **约 15.6 GB 降到约 0.47 GB**，GPU 从 **90% 降到约 26%**，CPU 从 **32.7% 降到约 12.7%**；30 GIF + 24 个 1080p H.264 视频混播从 **1.7 fps、视频丢帧 40%** 恢复到 **30 fps 视频正常播放、界面交互 59.4 fps、视频丢帧 1.5%**。完整原始报告与复现脚本保存在 `D:\UGit\RefBoard-bench`。

## 0. 本次反馈修复（2026-12-19 上午）

用户反馈的问题均已复现、修复并验证：

1. **视频逐帧失效 + 缺 DLL 弹窗**：根因是环境里的 `ffprobe.exe` 是缺少 `libavutil-60.dll` 等依赖的副本；应用改为“选中视频不立即探测、按 `,`/`.` 才首次调用”，于是此时触发系统缺 DLL 弹窗并失败。修复：启动时设置 `SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX`（子进程继承，不再弹系统对话框）；FFprobe 先用 `-version` 静默探测并缓存，失败自动跳过；逐帧时间戳新增 **FFmpeg `framecrc`** 快速回退（只需 FFmpeg，180 帧实测约 107 ms），以及 **`showinfo`** 次级回退；失败只以 toast 提示。已删除损坏的 FFprobe 副本。验证：无 FFprobe 时真实 App 选中视频→逐帧按需加载 180 帧、前进/后退各一帧成功、无弹窗；有有效 FFprobe（`REFBOARD_FFPROBE` 指向 Krita 自带版本）时快路径同样通过 `embedded_frame_index` 测试。
2. **多选「统一尺寸」拉伸/压缩**：`scene::layout("size")` 原先把所有素材宽高直接设为第一个素材的宽高，忽略各自宽高比。现改为**等比缩放至第一个素材的宽高框内**（`scale = min(target_w / w, target_h / h)`），至少一边贴齐目标框，不改变宽高比；「统一宽度/高度/面积」原本就等比。验证：新单元测试 + 真实 App 用 300×100、100×300、200×200 三个不同比例素材执行统一尺寸 → 结果 300×100、33.33×100、100×100；`app-fixes-test.mjs` 4/4。
3. **WebView2Loader.dll 打包进 exe**：新增 `vendor/webview2-com-sys`，内嵌官方 x64 `WebView2Loader.dll`，用 `GetProcAddress` 解析 5 个入口；首次使用释放到 `%LOCALAPPDATA%\RefBoard\Runtime\WebView2Loader-0.39.1.dll`（缓存按版本命名，加载前校验字节与内嵌数据一致，损坏时覆盖重写；若 exe 旁已有兼容 DLL 则优先使用）。最终 `RefBoard.exe` 导入表中**不再有 WebView2Loader.dll**，可单独复制运行；发布 zip 不再包含该 DLL。验证：只含单个 exe 的干净目录启动成功、自动释放 loader、WebView2/CDP、视频逐帧与 GIF 播放均正常；在运行时缓存中放入 10 字节损坏文件后再启动，能自动覆盖为正确 160,880 B loader 并正常通过视频 4/4。
4. **FFmpeg 转换视频总是提示无法转换**：根因是本机 `ffmpeg.exe` 为精简构建（FDM 附带），只包含 `h264_mf` / `mpeg4` / `aac`，**没有 `libx264`**；而 `convert()` 硬编码了 `-c:v libx264 -preset veryfast`，FFmpeg 直接报 `Unrecognized option 'preset'`，应用又只显示通用错误。修复：转换前解析 `ffmpeg -encoders`，**优先 `libx264`，缺失时自动回退 Windows Media Foundation `h264_mf`**（`-rate_control quality -quality 80`，H.264 + AAC）；失败时把 FFmpeg 的最后一行错误带进提示；两种编码器都没有时明确提示安装完整版 FFmpeg；新增 `REFBOARD_FFMPEG` 路径覆盖便于测试。验证：同一台机器上真实 App 将 AVI 转成 1920×1080 / 6 s MP4 并在 WebView2 中正常播放；带音轨 AVI 转换输出 H.264 + AAC；`convert_and_stream` 集成测试在精简 FFmpeg 下通过。
5. **转换格式交互过于简单粗暴**：点击「用 FFmpeg 转换格式…」原先立刻按默认格式开始转换，无法选择目标格式，也没有确认步骤。现在点击后先请求后端探测 `ffmpeg -encoders` / `-filters` 并弹出格式选择框：视频可选 **MP4（推荐）/ MOV / MKV / GIF 动图**，编码器可用时还会出现 **WebM**；图片可选 **PNG（推荐）/ JPEG / BMP**，编码器可用时出现 **WebP**。默认选中推荐项；单选切换会同步更新底部「转换为 X」按钮；只有点击该按钮才开始转换，点击「取消」/Esc 不做任何事。每个选项带编码器/尺寸/用途提示。验证：视频对话框 10/10（先弹窗且未转换、切换 MOV 更新按钮、取消中止、确认 MP4 播放、确认 GIF 生成 90 帧动画）；图片对话框 4/4（PNG→JPEG→BMP→PNG 尺寸保持）；另用支持 VP9/Opus 的 FFmpeg 验证 WebM 选项出现、转换及 WebView2 播放 4/4。
6. **多选 GIF/视频/图片复制后粘贴，偶尔得到整张截图**：旧 `copy()` 把素材快照放进内部剪贴板的同时，异步把**合成的 PNG 截图 + 识别 token** 写入系统剪贴板——对多个全尺寸 GIF 合成需要数秒。旧逻辑只比较 token 文本；写入完成前按 `Ctrl+V` 时，系统剪贴板仍是上一次复制的截图/旧 token，token 不匹配后直接走「粘贴图片」分支，出现一张“粘贴图像.png”（多张卡片的整体截图）；菜单粘贴先读到 image 条目或旧 `clipboard.length` 兜底也会触发。用户进一步明确：**不需要“外部得到整体截图”，复制到别的软件或另一个 RefBoard 时应当还是原始素材**。最终修复：
   - 完全移除复制时的 `pngData`/画板截图写入；新增 `src/clipboard.rs`，通过 Win32 **CF_HDROP** 把选中素材的真实文件写入系统剪贴板（保留文件名与完整字节；多个素材为多文件；临时文件在 `%LOCALAPPDATA%\RefBoard\Clipboard\<token>\`，7 天后清理）。图片仍是图片文件、GIF 仍是动画 GIF 文件、视频仍是视频文件；不再产生任何整体截图或合成位图。
   - **同一个 RefBoard 窗口**仍用内部剪贴板精确复制 items（保留位置、编组、裁剪等）。Rust 在写入后记录 `GetClipboardSequenceNumber`；粘贴时比较序列：一致 → 内部复制；不一致 → 读取 CF_HDROP 文件导入（另一个 RefBoard 窗口或外部文件列表）；没有文件 → 外部图片/文字走系统剪贴板读取。复制后写入未完成/失败时，`Ctrl+V` 和菜单粘贴直接复制内部素材；连续复制由 JS 队列串行化，只让最新一次生效。
   - **另一个 RefBoard 窗口**粘贴 CF_HDROP 文件后成为真实的 GIF/视频/图片素材（实测 GIF 原生动画）；这些文件不会被后续复制或源窗口退出删除（保留 7 天）。纯文字卡片复制写入 `CF_UNICODETEXT`（外部得到文字），同窗口粘贴仍精确复制原卡片。
   - 验证：GIF 10/10（含写入中 Ctrl+V/菜单粘贴、写完粘贴、连续两次复制、外部文字/图片、剪切）；视频 4/4、图片 4/4；系统剪贴板检查 GIF/视频/图片各 4/4（CF_HDROP 真实文件、文件大小匹配、`ContainsImage=false`）；跨 RefBoard 窗口 4/4（实际按 Ctrl+V 得到 2 个动画 GIF、源窗口再次复制并退出后仍可读取）；纯文字卡片 2/2（系统剪贴板为文字、同窗口仍精确复制卡片）。
7. **移除「添加视频」入口，新增「嵌入应用窗口…」实时卡片**：按反馈删除没有必要、与添加文件重复的「添加视频…」菜单项与 `Ctrl+Shift+V` 快捷键（`打开` 子菜单保留打开…/打开最近场景/打开图像…）。在「添加」子菜单的「添加文件…」正下方新增「嵌入应用窗口…」：
   - **选择窗口（可滚动、完整名称）**：枚举当前可见的顶层应用窗口（进程/应用名、窗口标题、窗口尺寸、最小化状态；排除 RefBoard 自身与系统桌面/任务栏壳窗口），支持按标题或应用筛选、刷新列表；浏览器窗口（实测 Microsoft Edge）可作为普通运行窗口嵌入。选择器使用独立的可滚动列表（实测 13 个窗口时 `scrollHeight 752 / clientHeight 368`，滚轮/滚动条可滚到末项）、固定宽度 620px、底部保留操作栏；窗口名称完整换行显示（不再单行省略），带可见滚动条与窗口数量提示；行内显示应用名、尺寸与最小化标记。
   - **实时画面（质量/帧率优化）**：新增 `src/embed.rs`，用 Windows Graphics Capture (WGC) + D3D11 抓取所选窗口（含标题栏，遮挡时也能取到画面）；**取消 1280 缩放上限，最大边提高到 2560，常见窗口按原生分辨率编码、不重采样**（仅超过 2560 时用高质量立方缩放）；WIC JPEG 质量 **92**（通过 `BitmapEncoderQuality` 设置，默认约 75）；编码上限从 16 fps 提高到约 **30 fps**（33 ms）且尺寸变化帧优先编码，避免静态窗口在 resize 后卡在旧尺寸。后端通过本机回环 HTTP 连接（127.0.0.1 随机端口 + 每次运行随机 token）推送 multipart JPEG 实时流，前端用单个 `fetch` 流解析，`createImageBitmap` 解码后直接画到卡片 `<canvas>`；**去掉每帧 HTTP 轮询、对象 URL 与 `<img>` 换源**，只保留一个长连接；回环流不可用时回退到 `/embed/<id>` 轮询。待处理帧队列容量 2、约 30 fps 节流；离屏/窗口隐藏时暂停编码；最小化显示「窗口已最小化」并在恢复后继续；关闭窗口显示「窗口已关闭」并停止抓取，卡片保留可删除；删除卡片/切换场景/退出时 abort 流、停止抓取并清理临时 JPEG。
   - **比例/大小同步与清晰度**：卡片添加时按源窗口像素密度计算：初始大小不超过屏幕可用区域，且在当前相机缩放下不会把源像素放大（`scale ≤ 1 / (zoom·DPR)`，实测初始 802×532 源显示为 550 屏幕像素）。卡片缩放沿用等比手柄；外部窗口大小/比例变化时（WGC `ContentSize` 变化、`Recreate` 帧池）按当前“源像素→画板单位”系数**同时更新卡片宽度和高度**（实测 802×532→406×613：卡片 764×507→387×584，比例 1.5075→0.6623；Edge 886×593→466×653：卡片 766×512→403×564，比例 1.494→0.714）。卡片在当前缩放下始终不超过源像素（不拉伸模糊）；手动放大超过源分辨率时仍受源窗口分辨率限制。窗口尺寸变化不写入撤销栈，但标记场景已修改。
   - **保存/导出**：嵌入卡片保存窗口信息（hwnd、标题、应用、尺寸、位置），重开场景自动尝试重新连接仍在运行的同一窗口；导出 PNG 与场景缩略图直接绘制卡片画布最近一帧。
   - **验证**：菜单布局 `app-menu-test.mjs` **5/5**；选择器滚动/完整名称 `app-embed-picker-scroll-test.mjs` **4/4**（13 个窗口中 10 个测试窗口完整显示；滚到底部可见末项并成功嵌入）；真实窗口嵌入 `app-embed-test.mjs` **17/17**（窗口列表、筛选、刷新、选择、原生分辨率帧、比例与大小同步、无放大拉伸、最小化/恢复、关闭/删除、端点清理、PNG 导出）；Edge 浏览器窗口 `app-embed-browser-test.mjs` **5/5**；保存/重开重连 `app-embed-persist-restore.mjs` **4/4**（含重连后继续跟随缩放）；性能 `app-embed-perf-test.mjs`：1 张 900×600 动画 Edge 窗口（886×593 原生）**25.3 帧/秒**，RefBoard 单核 CPU **17.2%**（6 核整机约 2.9%），工作集 **56.6 MB**；1600×900 窗口（1586×893 原生）**19.3 帧/秒**，单核 CPU **32.3%**，工作集 **60.3 MB**。对比上一版 10.5 fps / 27.2% / 54.7 MB：帧率约 2.4×、CPU 更低，且取消缩放上限并提高 JPEG 质量与卡片像素密度。
8. **直接放入外部窗口，不捕获（实验性，随 v0.1.16 发布）**：按反馈「能不能不捕获，直接把外部程序窗口放进来」实现第二种嵌入方式，并设为选择器默认；实时画面保留为兼容方式，可在选择器或卡片右键菜单切换。
   - **原生嵌入**：新增 `src/direct.rs`。用 `SetParent` 把目标顶层窗口临时变成 RefBoard 主窗口的原生子窗口；先写入 `WS_CHILD|WS_VISIBLE|WS_CLIPSIBLINGS|WS_CLIPCHILDREN` 再 `SetParent`（Tao/wry 主窗口需要此顺序，否则 `GetParent` 为空），并在调用线程临时切到 `DPI_AWARENESS_CONTEXT_UNAWARE` 以兼容 DPI 不感知的旧程序；同时给主窗口补 `WS_CLIPCHILDREN`。保存原 parent、style、exstyle、`WINDOWPLACEMENT`；删除卡片 / 切换场景 / 正常退出时 `SetParent` 回原父级并恢复样式、位置、显示状态；后台 watcher 每 280 ms 检测窗口关闭或脱离；不写入任何画面像素，不做 JPEG/WGC 计算。
   - **叠加与同步**：目标窗口放在 WebView2 之上、RefBoard 客户区内（自动被主窗口裁剪），按卡片屏幕矩形实时 `SetWindowPos`；原生窗口直接贴合卡片边界，不再留下固定 5–10px 屏幕内边距。卡片拖动/缩放/相机平移缩放时同步移动缩放原生窗口（贴边实测 `[390,380,420,280]`、0.6× 时 `[466,370,252,168]`、非等比 `[390,380,490,305]`）。卡片上方有 26px 屏幕高度的「直接嵌入」标题条（拖动移动卡片，四角手柄等比缩放）。**打开菜单不再隐藏原生窗口**：把菜单矩形加入窗口 region 遮挡，菜单覆盖处显示菜单、其余保持嵌入画面；关闭菜单即恢复。仅对话框、卡片离屏或窗口隐藏时临时隐藏原生子窗口，关闭后恢复。
   - **回退与切换**：直接嵌入失败（最小化、拒绝 SetParent、权限级别不同等）会发 `embedDirectFailed`，前端自动改成实时画面并 toast；右键卡片有「改用实时画面」/「改为直接放入窗口」；最小化的应用现在仍出现在选择器（使用恢复位置尺寸），选择后自动走实时画面。直接嵌入卡片保存 `embedMode:"direct"` 与窗口信息，重开场景自动重连；直接嵌入不支持旋转/裁剪/导出截图（导出占位），这些能力保留在实时画面方式。
   - **验证**：`app-embed-direct-test.mjs`（真实 Microsoft Edge 窗口）**10/10**：默认直接模式；`GetParent=RefBoard`、style `0x56000000`；WGC 截取 RefBoard 窗口验证真实 Edge 内容渲染（平均亮度 91，占位背景约 <45）；卡片移动/缩放后原生窗口矩形逐像素同步；在嵌入窗口内点击使 Edge 页面计数 0→1（真实输入）；打开帮助对话框时窗口隐藏、关闭后恢复；删除卡片后 Edge 恢复原矩形 `800,100,1700,700`、原 style `0x16CF0000`、父级 0；再次嵌入后 `send("exit")` 退出 RefBoard，Edge 仍存活并恢复原位置。`app-embed-fallback-test.mjs` **7/7**：最小化窗口被直接模式拒绝后自动回退实时画面，恢复窗口后继续出帧；两种模式右键互切（直接→实时恢复原窗口并重启流；实时→直接重新 reparent）；目标窗口在删除卡片后仍存活。截图 `reports/app-embed-direct.jpg`。
   - **兼容性如实记录**：Edge/Chromium 与文件资源管理器在本机 Tao 宿主下能正常显示为原生子窗口；自建的 WinForms 渐变测试窗口在 Tao 宿主下虽然父级/矩形/样式均正确但画面保持空白（同样的 WinForms 窗口在 WinForms 宿主原型中显示正常），因此这是已知限制，界面提示「个别程序若显示空白请改用实时画面」；自动回退只覆盖 SetParent 明确失败的情况，无法自动识别画面空白。直接嵌入本质是修改外部窗口的父级：正常删除/切场景/退出都会恢复，**强制结束 RefBoard 进程可能导致外部窗口被一并销毁**，README 已注明；不确定时请选「实时画面」。
9. **嵌入应用快捷键、持久叠放层级与原生裁切（随 v0.1.16 发布）**：
   - **快捷键**：新增 `Ctrl+Shift+W` 打开「嵌入应用窗口…」选择器（`commands.embed`，菜单与命令面板自动显示）；选中嵌入卡片后，`Ctrl+Alt+D` 改为直接放入窗口、`Ctrl+Alt+C` 改用实时画面（沿用右键菜单里的两个模式命令）。自动审计 87 条命令/75 个快捷键，无重复、未占用原有键位；通过真实键盘事件测试 `Ctrl+Shift+W/C/D`，右键标题栏菜单也显示 `Ctrl+Alt+C`。
   - **持久卡片层级**：新增独立的 `stackOrder`（底→顶 id 序列），把“选中置顶”从临时选中层改为持久层序；`stackSequence()` 把新普通卡片追加到顶、新注释框放到最底、异常/缺失 id 过滤，并保证任何注释框的成员排在其背景之后（即使后来才被拖入已置顶的框）。点击或选择卡片时 `raiseSelection()` 把选中的普通卡片按点击顺序移到序列顶部；选中注释框时按「注释框 → 其它选中卡片 → 全部成员」的顺序整块置顶；Shift 多选新卡片最上、点击已选中的卡片提到最上。**点击空白只会清除选择，不再改变 `stackOrder`**，因此最后选中的卡片（含注释框）会一直留在上层；层序可通过场景保存并在重开后恢复（`Scene.layerOrder` / `loaded.layerOrder`，旧场景缺省为空）。`snapshot()` 记录 `stack`，undo/redo/取消手势可恢复；拖拽结束时把当前层序写入撤销快照，所以撤销移动不会把刚置顶的卡片打回下层；`Ctrl+A` 不改变层序；「置于顶层/底层」仍按原逻辑重排（并清空临时层序）；「图层」列表和上一张/下一张顺序跟随 `stackSequence()`。
   - **层级公式**：`render()` 按 `#world` 内相对层号分配：持久卡片顺序 `1..n` < 选中卡片 `10n+rank` < 选中注释框的成员 `11n+base` < 直接嵌入标题栏 `20n+1+base` < 注释窗口标题栏 `30n+1+base`（`rank` 来自 `selection` 插入顺序，`base` 来自 `stackSequence()`）。新建注释框默认位于卡片后方；一旦选中并置顶，它会连同成员保持在上层（成员始终在框背景之上），标题栏始终在最上层；直接嵌入标题栏始终高于所有卡片。普通卡片四角 8px 手柄通过 5px 的裁切边距完整保留；直接嵌入卡片自身则只在四角手柄处挖孔，其余区域保留原生画面（见第 11 条）。
   - **标题栏独立层级**：直接嵌入的 `.embed-head` 从 `.item` 内部移到 `#world` 顶层（与卡片同级，不再是会受限的子层），在 `place()` 中以世界坐标同步 left/top/width，`top: calc(itemTop - 27px * var(--inv))`，高度/字号沿用 `--inv`，因此缩放时保持 26 CSS px 高度与 27px 间距。命中测试、选择、拖动、右键菜单通过 `.item, .embed-head` 解析所属卡片，双击/点击行为保持；原生窗口不可用时节点与标题栏一起移除。
   - **原生窗口裁切与排序**：原生子窗口总在 WebView2 之上，仅靠 DOM z-index 无法实现选中卡片/注释标题盖住原生画面。`syncDirectRects()` 收集层级高于该卡片的 DOM 元素视口矩形（选中/提升的卡片、注释框背景与成员、全部标题栏与标题、选中普通卡片外扩 5px 的手柄边距、**所有菜单矩形**、以及直接嵌入卡片自身被选中时的四角手柄小矩形），去重后随 `embedDirectRect` 发给 Rust；`direct.rs` 用 `SetWindowRgn`/`CombineRgn(RGN_DIFF)` 从原生窗口区域中挖掉这些矩形，并限制最多 96 个矩形。`embedDirectRect` 同时携带卡片有效层级 `z`，Rust 按 `z` 升序对所有可见原生窗口 `SetWindowPos(HWND_TOP)`，从而选中的直接嵌入卡片也能盖过其它直接嵌入窗口。**菜单打开时不再整窗隐藏**：只挖掉菜单矩形，关闭后恢复；对话框/离屏/窗口隐藏时整窗隐藏；**恢复独立窗口（删除、切换方式、切场景、退出、脱离）时显式清除 window region**，避免裁切残留。区域在 96 DPI 下以屏幕像素同步；旋转卡片使用外接矩形近似。
   - **验证**：`app-embed-layer-shortcuts-test.mjs`（真实 Edge 窗口 + WGC 截屏取色）**33/33**：快捷键唯一性与 `Ctrl+Shift+W` 打开选择器；真实鼠标点击两个重叠卡片分别置顶；**点击空白取消选择后，最后点击的卡片仍留在上层**（两个方向各测一次）；**选中注释框后点击空白，框背景与标题仍保持在上层**；Shift 多选时新卡片置顶、点击已选卡片提升；直接嵌入标题栏层号高于选中卡片且该处命中标题栏；WGC 取色确认选中蓝卡裁切盖过原生 Edge（颜色与蓝卡中心一致）、未选中且层级更低的橙卡位于原生窗口下方；注释标题覆盖标题栏（层号 `121 > 83`）并在移入原生区域后裁切显示（像素相对 Edge 变化）；**直接嵌入窗口贴边**（重叠初态卡片 `[310,265,500,310]` 与原生矩形逐像素一致，不再是带内边距的 `[316,271,489,299]`）；**右键打开菜单时原生窗口不消失**，菜单与原生窗口的交集全部作为 occluders 传入且截图仍能看到菜单外的 Edge 画面；**左键点击菜单外关闭**、**左键点击「窗口 → 锁定窗口」子菜单项**后原生窗口均保持可见；点击/右键标题栏可选中卡片并弹出含快捷键的菜单；拖动标题栏 `(-100,-20)` 时卡片与原生窗口同步（期望 `[210,245,500,310]`、实际逐像素一致）且拖动后仍贴边；缩放 1.35× 时标题栏仍高 26 CSS px、上移 27px；`Ctrl+Alt+C`/`Ctrl+Alt+D` 往返切换并恢复/重新嵌入；重叠时 `GetWindowRgn` 为 `COMPLEXREGION`，删除恢复后为 0（无残留）。截图 `reports/app-embed-layers-overlap.jpg`、`app-embed-menu-open.jpg`（菜单覆盖在仍可见的原生窗口上）、`app-embed-layers-title-native.jpg`、`app-embed-layers-title-header.jpg`、`app-embed-layers-after-drag.jpg`。层序持久化：`app-layer-persist-save.mjs` + `app-layer-persist-restore.mjs` **3/3**（置顶→点空白→保存→重开，卡片仍在上层；重开后点空白仍保持；再选另一张卡同样置顶并保持）；结果 `reports/app-layer-persist-results.json`。回归：`app-embed-direct-test.mjs` **10/10**、`app-embed-fallback-test.mjs` **7/7**、`app-embed-test.mjs` **17/17**、`app-embed-persist-restore.mjs` **4/4**、菜单 **5/5**、GIF 功能 **10/10**、剪贴板 **10/10**、Rust 单测 56。
10. **非等比例缩放、尺寸菜单与重置图像比例（随 v0.1.16 发布）**：
   - **快捷键与命中范围**：pointerdown 只有在目标元素是四角 `.handle`（边界缩放框）且只按 Ctrl（不按 Alt/Shift）时才进入新的 `stretch` 模式；鼠标在卡片内部时 `Ctrl+左键` 仍是 `rotate`，普通手柄拖动仍是等比 `handle`，内部 `Ctrl+Alt` 仍是 `scale`。手柄增加悬停提示「拖动等比缩放；按住 Ctrl 拖动可非等比缩放」。不新增键盘快捷键。
   - **非等比例数学**：按下时取手柄中心（而非初始像素）作为对角锚点，通过 `anchor`（单卡片/注释框成员组为对应框中心，多选为选区包围盒中心）镜像得到固定对角点；缩放轴 `axisAngle` 对单卡片与带成员的注释框取其自身旋转角，多选取世界轴。拖动位移投影到局部 X/Y 轴：`sx = clamp(u/u0, 0.01, 100)`、`sy = clamp(v/v0, 0.01, 100)`，各选中项的中心与宽高按 `(sx, sy)` 独立缩放；对角保持不动、角度不变，越过对角时夹到最小比例而不翻转。旋转卡片沿自身方向拉伸；多选时全部项按同一组水平/垂直比例变化；注释框成员缩放后由 `fitFrame` 重新贴合；直接嵌入的原生窗口通过 `syncDirectRects` 逐像素跟随新矩形，实时画面卡片则由 `setEmbedSize` 按 `w/embedW` 与 `h/embedH` 分别保留比例，外部窗口后续缩放不会抹掉用户手动做的非等比拉伸。
   - **图像 → 尺寸 → 重置图像比例**：原「统一」子菜单更名为「尺寸」，保留「统一高度/宽度/尺寸/面积」，分隔线后新增 `resetAspect`「重置图像比例」。新增 `sourceAspect(i)`：嵌入卡片取源窗口 `embedW/embedH`（或 `baseW/baseH`），图片/视频/GIF 优先取自然尺寸 `baseW/baseH`，缺省时从 DOM 的 `<img>.naturalWidth/Height`、`<video>.videoWidth/Height` 或 `GifPlayer.width/height` 读取；注释框、文字/链接卡片、手绘和附件不参与。重置时保持每张卡片的中心与面积不变，按 `w' = sqrt(area × ratio)`、`h' = area / w'` 恢复源宽高比；支持多选，逐张独立重置（锁定项跳过，混合选择只处理符合条件的图像），不改变旋转角度、位置或源文件，注释框随成员重新贴合，直接嵌入/实时画面卡片同步新矩形；toast 报告重置数量。禁用态基于 `movable().some(canResetAspect)`。
   - **验证**：`app-stretch-aspect-test.mjs`（真实鼠标 + 真实 Edge 窗口）**19/19**：Ctrl+左键在卡片内部仍是旋转（角度变化、宽高不变）；旋转 58° 的卡片在四角手柄上 Ctrl+左键拖动进入 `stretch`，按自身轴预期 `360+80.6 × 240-49.9` → 实测 `433.14 × 179.58`、对角误差 `0.000002px`、角度不变、比例从 1.5 变 2.41；无 Ctrl 手柄拖动仍等比（比例保持 1.5）；未旋转图片 Ctrl+手柄独立改为 `334.7+80 × 223.1-40`、对角误差 `0.005px`；菜单「图像 → 尺寸」包含「重置图像比例」且多选可用；多选重置后两张图片比例恢复为 4:3（`1.3333`），中心/面积完全保持，旋转卡角度保持，toast「已重置 2 项图像比例」；直接嵌入卡片初始原生窗口与卡片逐像素一致 `[390,380,420,280]`，选中时四角手柄处挖出 5×5 小孔（`GetWindowRgn` 为 `COMPLEXREGION`），相机 0.6× 时卡片 `[465.8,369.6,252,168]` 对应原生 `[466,370,252,168]`（无随缩小而变宽的边框）；Ctrl+拖角非等比变为 `490×305`，原生窗口同步 `[390,380,490,305]`；重置后恢复 3:2（`473.47×315.65`）、面积不变，原生窗口同步 `[398,375,473,316]`；无图像选择时禁用、选中嵌入时启用；删除后外部 Edge 恢复原窗口。截图 `reports/app-stretch-aspect.jpg`（旋转蓝卡 + 拉伸橙卡）、`reports/app-stretch-embed.jpg`；结果 `reports/app-stretch-aspect-results.json`。回归：`app-embed-layer-shortcuts-test.mjs` **33/33**、`app-gif-zoom-focus-test.mjs` **10/10**、`app-layer-persist-restore.mjs` **3/3**、`app-embed-test.mjs` **17/17**、`app-embed-browser-test.mjs` **5/5**、`app-embed-direct-test.mjs` **10/10**、`app-embed-fallback-test.mjs` **7/7**、`app-embed-persist-restore.mjs` **4/4**、菜单 **5/5**、GIF 功能 **10/10**、剪贴板 **10/10**、Rust 单测 56。
11. **直接嵌入窗口贴合卡片边界、打开菜单不再消失（随 v0.1.16 发布）**：
   - **问题与根因**：`syncDirectRects()` 为给选中边框/四角手柄留位置，把原生窗口向内缩进 `max(5, 4/z+1.5)` 屏幕像素；卡片越小、相机越远，恒定空隙占卡片比例越大（「卡片缩 2 倍、内部窗口缩 4 倍」的观感）。另外打开菜单时把 `#menus` 非空放入统一 `hide` 条件，整块原生窗口被隐藏，所以菜单一出现嵌入应用就整体消失。
   - **贴合边界**：原生矩形改为卡片屏幕矩形的 `left/top/w/h` 四舍五入值，不再内缩。选中直接嵌入卡片时，只把该卡四角 `.handle` 的包围盒（外扩 1px 并裁剪到原生矩形）加入 occluders，由 `SetWindowRgn` 在四角挖出小孔：手柄可见可点，原生画面其余部分一直延伸到卡片边界。非选中状态不挖孔；普通选中卡片/注释框仍沿用 5px 选区边距；原生窗口仍按 `z` 排序，在对话框、离屏、窗口隐藏时隐藏。
   - **菜单不再隐藏应用**：`hide` 条件去掉 `#menus`；`syncDirectRects()` 将 `#menus .menu` 矩形（pad 1）作为最高优先级 occluder，打开菜单时保持原生窗口可见、只在菜单覆盖处挖孔；`menu()` 与子菜单 `show()` 立即调用 `syncDirectRects()`，子菜单展开时即时补孔；关闭菜单、左键点菜单外或左键点菜单项（`closeMenus()`）后恢复。对话框仍整窗隐藏（`app-embed-direct-test` 验证隐藏→关闭后恢复）。
   - **验证**：`app-embed-layer-shortcuts-test.mjs` **33/33**：重叠初态卡片 `[310,265,500,310]` 与原生窗口逐像素一致；右键打开菜单后原生窗口仍可见（`visible=true`），菜单与原生窗口交集全部出现在 occluders 中，WGC 截图 `reports/app-embed-menu-open.jpg` 可见菜单外仍是 Edge 画面；左键点菜单外、左键点「窗口 → 锁定窗口」子菜单项后原生窗口均保持可见；拖动标题栏后原生矩形 `[210,245,500,310]` 仍与卡片完全贴合。`app-stretch-aspect-test.mjs` **19/19**：初始贴边 `[390,380,420,280]`；选中时 4 个 5×5 角孔（`GetWindowRgn` 为 `COMPLEXREGION`）；相机 0.6× 时卡片 `[465.8,369.6,252,168]` 对应原生 `[466,370,252,168]`；非等比拉伸后 `[390,380,490,305]`；重置后 `[398,375,473,316]`。回归：`app-embed-direct-test.mjs` **10/10**（真实输入、对话框隐藏/恢复、删除/退出恢复）、`app-embed-fallback-test.mjs` **7/7**、`app-embed-test.mjs` **17/17**、`app-embed-browser-test.mjs` **5/5**、`app-embed-persist-restore.mjs` **4/4**、`app-layer-persist-restore.mjs` **3/3**、菜单 **5/5**、GIF 功能 **10/10**、剪贴板 **10/10**、Rust 单测 56。
12. **连续放大播放 GIF 不再卡顿：可见 GIF 全部高清（上限 4 个）（随 v0.1.16 发布）**：
   - **现象与定位**：新增 `app-zoom-playback-probe.mjs` 在 30×1920×1080 GIF 场景连续滚轮放大（`cam 0.094→0.278→0.72→2.138`），同时采样 rAF、longtask、`startNative`/`snapshotNative`/`setActive` 与视频 `getVideoPlaybackQuality`。最初版本：第一次放大后 20 个 GIF 从 360p 代理切回 1080p 原图（`startNative` 在 hold1 内完成 20 次，总 3131ms、单次最长 298ms，另有 7 个 pending）；第二次放大时主线程 **28.0fps、p95 199.9ms、3 个 longtask 共 310ms**；此时屏幕上 9 个 GIF 的显示长边均 534 device px，13 个原图 + 7 个待切，全部一起切原图。`snapshotNative`/`freezeNative` 每次仅 1–2ms，不是主因；主因是**多个 1080p 动态 GIF `<img>` 同时加载/解码**。中间曾尝试「只保留一个焦点 GIF 高清」，虽回到 60fps 但放大后其它可见 GIF 仍模糊，不符合正常使用习惯（通常放大后同屏 ≤4 个 GIF）；最终改为**可见集合全部高清、上限 4 个**。混播（30 GIF + 24 视频）最初版本第 3 段缩放时视频掉帧 24%（12/50），与 GIF 原图加载风暴重叠；视频单场景缩放无 longtask（57–59fps、掉帧 0–5.56%），说明视频自身不是主因，混播时被 GIF 解码挤占。
   - **修复**：`detailGifIds(focusId)` 选出当前可见的 GIF（`gif(i) && itemOnScreen(i, 0)`）：可见数 ≤4 时**全部进入高清集合**；超过 4 个时按「当前单选 GIF → 鼠标下的 GIF → 距视口中心最近」排序取前 4 个。`settlePlayback()` 对集合内 GIF 调 `retarget(i, cam[2], dpr, true)`，其余调 `retarget(..., false)`；`GifPlayer.retarget(..., allowOriginal = true)` 的第四参数为 false 时强制 `proxyWanted = true`（即使长边 >420 也保持 360p 代理），直接 `retarget(1000)`/`retarget(item,cam,dpr)` 的原有行为不变。**滚轮缩放期间暂缓切换**：`onwheel` 更新 `mouse` 与 `zoomBusyUntil = now + 180ms`，并重设 200ms 的 `zoomIdleTimer`；`zooming` 时 `settlePlayback` 跳过 GIF 的 `retarget`（不加载/不降档原图），手势停下约 0.2s 后触发 settle，在各自循环边界切换；这样连续缩放不会中途触发 1080p 解码。离屏/仅保留（retained）的 GIF 永远保持代理；选中但已离屏的 GIF 也不在集合内。缩回全图后全部回代理。暂停、逐帧、精确导出仍走原图。GIF 的 4 个名额与切换策略只作用于 `GifPlayer`；视频由自己的小图/画面外代理逻辑处理（第 13 条），两者互不占用名额。
   - **验证**：`app-gif-zoom-focus-test.mjs` **10/10**（真实 App + 真实鼠标滚轮）：总览 30 个可见 GIF 时代理 30/原图 0（仅排队 4 个高清槽）；第一段放大 `cam=0.278` 时 9 个可见 GIF 长边均 534>420，**恰好 4 个进入 1920 原图**（优先鼠标下/中心，`detailIds=[15,21,9,14]`）、其余 5 个仍为 360p 代理、`visibleNonDetailOriginal=0`；第二段 `cam=0.72` 可见 2 个 GIF **全部为 1920 原图**、代理 0；第三段 `cam=2.138` 可见 1 个、1920 原图；`originals` 依次为 4/2/1，不超过 4，无离屏项留在原图。选中一个原本代理的可见 GIF（#8）后它进入 4 槽（#8 变为 1920），被挤出的旧项回代理，可见 4 个全原图、无隐藏原图；`fit()` 后 30 个全回代理。帧率：steady 60fps；zoomin1 60.0fps/p95 16.7ms、zoomin2 57.2fps/p95 17.0ms、zoomin3 60.0fps/p95 16.8ms，全部 **0 longtask**；加载 4 个原图的 hold1 仍 60fps/p95 16.9ms；切换选中项时 54.3fps/p95 33.3ms（单次最长 50ms，0 longtask；加载新原图时偶有单帧停顿）。探针 `app-zoom-probe-gifs-visible1.json`：第一段放大后 3 原图+1 pending、hold1 完成 4 次 `startNative`（总 441ms、单次最长 147ms），zoomin1 60 / hold1 60 / zoomin2 54.5（p95 33.2ms）/ hold2 58.1 / zoomin3 60fps，全程 **0 longtask**；对比最初 `gifs-inst`（28fps/p95 199.9/3 longtask 310ms、20 次原图加载）和中间单焦点 `gifs-fix1`（60fps、1 原图）。混播 `app-zoom-visible-media-test.mjs` **8/8**（30 GIF + 24 视频，真实鼠标滚轮，视频代理已就绪）：总览 30 GIF 与 24 视频均为低清代理（视频 480×270、播放中）；`cam=0.191` 时可见 9 GIF 边 367<420 全代理、7 个可见视频仍为代理；`cam=0.495` 时可见 2 个 GIF **均为 1920 原图**、可见 2 个视频均切回 `1920×1080` 原文件（`kind=original`, `paused=false/readyState=4/active=true`）；`cam=1.468` 时 1 GIF 原图 + 1 视频原文件播放；zoomin 58.7/58.4/53.0fps、p95 17.2/16.8/33.4ms、0 longtask；缩放段视频掉帧 5/753=0.66%、全程 7/2875=0.24%。探针 `app-zoom-probe-mixed-videoproxy1.json`：概览 24 视频 proxy 480；`cam=0.495` 可见 GIF #28/#33 为 1920、可见视频 #27/#34 为 original 1920×1080；zoomin 58.7/56.8/58.6fps、0 longtask。视频单场景 `videos-proxy1`：概览 24 代理 480×270；`cam=0.278` 可见 9 视频全部原文件 1920×1080、离屏保持代理；三段 zoom 58.7/58.3/58.6fps、0 longtask。对比最初 `mixed-inst` 的 zoomin3 掉帧 24%（单焦点探针 4.17%）。结果 `reports/app-gif-zoom-focus-results.json`、`app-zoom-visible-media-results.json`、`app-video-proxy-results.json`、`app-gif-zoom-focus-console.txt`、`app-zoom-visible-media-console.txt`、`app-video-proxy-console.txt`、`reports/app-zoom-visible-media.jpg`（2 GIF + 2 视频放大后均高清）、`app-zoom-visible-media-deep.jpg`、`app-video-proxy.jpg`、`reports/app-zoom-probe-*.json`。
   - **取舍**：放大停下后（约 0.2s + 下一个 GIF 循环边界），可见 GIF 全部切高清；**只有同屏可见 GIF 超过 4 个时**，才由「选中 > 鼠标下 > 靠中心」选 4 个高清，其余保持代理。连续滚轮期间不加载新原图，先保证缩放顺滑，停下后再切高清。隐藏或仅保留的 GIF 不占高清名额。视频不占 GIF 名额，其小图/画面外代理策略见第 13 条。
13. **视频小图 / 画面外低清代理（480 宽 H.264）与原生帧导出（随 v0.1.16 发布）**：
   - **策略**：非选中视频在「显示长边 ≤420 设备像素（与 GIF 阈值相同）或不在视口内」时使用后台生成并缓存的 480 宽 H.264 代理；放大后可见的视频（长边 >420）与当前选中的视频使用原文件 1920×1080 源。离屏视频原本就会暂停（保留带滞回）；改为代理后即使仍在保留区播放也只解码 480p，离开保留区则暂停在代理帧。连续滚轮缩放期间暂缓视频换源（沿用 `zoomBusyUntil`/`zoomIdleTimer`），停下约 0.2 秒后按最终镜头切换；`switchVideoSource()` 保存/恢复 `currentTime`、播放/暂停、`playbackRate`、`loop`、`muted`、`volume`，防抖期间不重复切换；从全图缩放回总览时全部切回代理。未选中且可见的小视频若代理尚未就绪，先播原文件，代理就绪后自动切换；从未可见过的离屏视频不会触发生成。
   - **生成与缓存**：`src/proxy.rs` 新增 `render_video(item, "480")`，`GET /media/<id>?vproxy=480`；`scale=w='min(480,iw)':h=-2:flags=bicubic`，H.264 编码优先 `libx264 -preset veryfast -crf 28`，FFmpeg 无 libx264 时自动改用 `h264_mf -rate_control quality -quality 80`（本机 WinGet/bench FFmpeg 属此类，实测 480×270/30fps 可播）；AAC 96k（有音轨时）、`+faststart`、无字幕/数据流；缓存 `%LOCALAPPDATA%\RefBoard\VideoProxy-v1\{sha256(content)}-480.mp4`，512 MiB LRU、单飞、复用全局最多 3 个低优先级 FFmpeg 槽、120 s 超时、`ftyp` 校验、启动 trim；`read_cache` 按扩展名区分 GIF/MP4 校验。HTTP 响应 `video/mp4`，支持 HEAD/Range（前端实际用 `fetch` 取整段 Blob）。原文件不修改。
   - **前端与健壮性**：`board.js` 为视频节点维护 `videoProxy` 状态（idle/loading/ready/failed）、`videoProxyActive`、`videoSourceKind`、`videoSwitching`、`videoSeen`；`requestVideoProxy()` 取 Blob→objectURL 后 `schedulePlaybackSettle()`；`switchVideoSource()` 保护 `i.time` 不被重放（首次加载仍应用保存时间）、保存 `videoOriginalAspect` 供「重置图像比例」使用；代理解码失败时丢弃代理并回原文件（不触发首帧占位），代理请求失败（如无 FFmpeg）标记 failed 并持续使用原文件；节点删除/场景重建时 abort 并 `revokeObjectURL`。
   - **导出质量**：小图/离屏代理播放时导出 PNG/复制图像仍须源分辨率——新增 `GET /media/<id>?frame=<秒>`（`preview::frame_at`，FFmpeg 从原视频按当前时间精确取一帧 PNG，原分辨率，最多 4096 边长），`videoExportFrames()` 对 `videoProxyActive` 的视频按当前 `currentTime` 取帧并复用 `gifExportFrames` 的 `overrides` 注入 `drawLayers`；选中/放大中的原文件视频继续直接绘制当前帧。复制/另存附件仍走原素材文件，不受影响；场景缩略图使用当前代理帧（缩略图仅 224px）。
   - **验证**：`app-video-proxy-test.mjs` **10/10**（真实 App + 真实鼠标滚轮，24×1080p 视频）：总览 24 个视频全部 `videoWidth=480/videoHeight=270`、`currentSrc=blob:`、`videoSourceKind=proxy`、`proxyActive` 且 24 个都在播放；滚轮放大到 9 个可见时 9 个全部切回 `1920×1080` 原文件并继续播放（centerPick #16 时间 1.53→4.04，未重启），离屏 15 个仍为代理、其中 8 个已暂停；继续放大到 4 个可见仍全部原文件、20 个离屏代理；`fit()` 后 24 个全部回 480p 代理且保持播放；选中一个小视频→切原文件 1920×1080 且时间 0.73→1.56 保持播放，取消选中→回 480p 代理且时间 1.56→1.57；`videoExportFrames` 在代理播放中返回 1920×1080 原帧，PNG 导出成功（base64 477,756 字符）且导出后代理仍活跃。`app-video-proxy-fallback-test.mjs` **2/2**（模拟 FFmpeg 不可用：`REFBOARD_FFMPEG` 指向失败程序且清空代理缓存）：24 个代理全部 failed，但 24 个视频仍播放原文件 1920×1080、无 media error、无首帧占位，时间继续前进。`app-fixes-test.mjs` **4/4**：选中视频切原文件后逐帧/FFmpeg 时间线仍正常（180 帧、±1 帧）；统一尺寸未受影响。`app-zoom-visible-media-test.mjs` **8/8**（混播，视频代理就绪）：总览 24 视频均为 480×270 代理；`cam=0.191` 可见视频仍代理；`cam=0.495` 可见 2 视频均切回 1920×1080 原文件、2 GIF 原图；`cam=1.468` 同样；zoomin 58.7/58.4/53.0fps、0 longtask；掉帧 0.66%/全程 0.24%。冷/热缓存冒烟 `app-video-proxy-smoke.mjs`：冷缓存（清空 VideoProxy-v1）在启动后 6s 开始探测时 6 个已就绪、18 个生成中，后续 16.2s 内 24 个依次就绪（总约 22s），全程 24 个原视频/代理均在播放，0 failed；热缓存 `proxyReadyMs≈1ms`、直接 24 个 480p 起播；24 个缓存共 6,914,285 B（0.14–0.51 MB/个），原 24 视频约 88 MB。探针 `app-zoom-probe-videos-proxy1.json` / `mixed-videoproxy1.json` 见第 12 条。结果 `reports/app-video-proxy-results.json`、`app-video-proxy-console.txt`、`app-video-proxy-fallback-results.json`、`app-video-proxy-fallback-console.txt`、`app-video-proxy-smoke.json`、`app-video-proxy-smoke-cold-console.txt`、`app-video-proxy.jpg`、`app-video-proxy-fallback.jpg`。
   - **边界/限制**：视频代理需 FFmpeg（与 GIF 代理相同；缺库/无编码器时自动失败回原文件，不弹错）；冷缓存需要后台转码一次（24 个 1080p 约 16–22s，低优先级、最多 3 个共享槽，期间先原画质播放）；代理 480 宽、保持原帧率与时间戳、H.264 8-bit（HDR 源会转 SDR）；当前选中的视频始终保持原文件（逐帧/导出精确），最多 1 个；从未进入视口/保留区的离屏视频不生成代理。旧第 4 节中 24 视频「全部 1080p 原文件解码」的基准是启用视频代理前所测；启用后概览改为 480p 代理，原 1080p 解码只发生在放大可见、选中或回退时；本次未重跑 36/48/54 项整机混播基准。

## 1. 测试环境与压力语料

- 操作系统：Windows 11 Pro 10.0.26300；CPU：Intel Core i5-8400（6 核 / 6 线程）；内存：32 GB；GPU：NVIDIA GTX 1060 3GB（驱动 32.0.15.8278）。
- 浏览器内核：Edge / WebView2 159.0.4402.55。
- 真实 App：`target\release\RefBoard.exe`（窗口 1159×708）；对照基线为同一份 0.1.11 源码加“仅透传 CDP 调试参数”后由相同工具链构建的可执行文件。
- 压力语料（`D:\UGit\RefBoard-bench\media`，共 245 MiB）：
  - 30 个 GIF：1920×1080、24 fps、2.5 s、60 帧循环；128 色 palette；共 157.7 MiB。
  - 24 个 MP4：1920×1080、30 fps、5–7 s、H.264（约 8 Mbps、GOP 30、faststart）；共 88.0 MiB。
  - 另复制得到 30 / 36 个视频的附加场景，用于确认硬件解码上限。
- 场景：6 列网格、间距 60 px、`camera` 精确全览；30 GIF 场景 30 项；24 视频场景 24 项；混合场景 54 项（30 GIF + 24 视频）；36 视频场景 36 项。场景与逐素材校验见 `D:\UGit\RefBoard-bench\scenes`。
- 指标口径：CPU 为 6 逻辑核归一化（100% = 6 核全满）；GPU 为采样到的 GPU 引擎利用率之和（可 >100%；`decode` 为 VideoDecode 引擎）；内存为 App 进程树的 Working Set（均值/峰值）；`steady` 为预热 2.5 s 后的约 5.5 s 稳态窗口，`interact` 为 2.5 s 的连续滚轮缩放窗口；GIF 代理缓存首次为冷、之后为热。

## 2. 根因（基线实测）

1. **GIF 走 `ImageDecoder` + 逐帧绘制全尺寸 canvas，缓存无上限**。每个 1080p / 60 帧 GIF 会被解码器缓存约 0.5 GB 原始帧；30 个 GIF 工作集达到 15–17 GB，GPU 约 90%，主线程每秒只画得出 2–3 帧，`requestAnimationFrame` 间隔 p95 达 384 ms（真实 App）。这是混合场景被拖垮的主因。
2. **每个 GIF 各自持有 rAF 与全量解码状态**，多 GIF 时重复调度、全量帧常驻；精确控制与普通播放共用昂贵路径。
3. **视频虽然使用 `<video>` 硬件解码，但被 GIF 拖入同一帧循环**：混合基线中 24 个视频的 `droppedFrames` 达 40.18%；同时每个视频无论是否选中都持续注册 `requestVideoFrameCallback`，选中视频会立即触发 FFprobe 全量时间线探测；离屏与最小化时也不停止。
4. **`.rboard` 内嵌素材共享一个 `Mutex<File>`**：大量视频 Range 请求与 GIF 读取在服务端被串行化；打开场景时还会把整个归档完整复制到临时文件。
5. **GIF 首帧 poster 每次固定读 4 MiB**；启动阶段把全部 GIF 完整下载到 JS 再解析，放大加载延迟。
6. **缩放时无差别反复冻结/解冻**：轻微缩放就触发离屏裁剪，重新载入大量 GIF，导致交互卡顿。

## 3. 优化内容

### 3.1 GIF 播放：原生 `<img>` 动画 + 精确控制双路径

`ui/playback.js` 的 `GifPlayer` 重写为混合状态机：

- 普通 1×、循环、从头播放：使用浏览器原生 `<img>` 动画（Chromium 自己的动画解码/合成路径），**不创建 `ImageDecoder`，不保留帧缓存，canvas 释放为 0×0**；用轻量虚拟时钟与 `?meta` 时间线同步帧索引。
- 暂停、逐帧、任意 seek、任意倍速、非循环、非 0 起点：切到 `ImageDecoder + canvas` 的精确路径；暂停时先同步把当前 `<img>` 帧画到 canvas 冻结，再异步解码精确帧；离开精确状态后立即关闭 decoder、释放整段帧缓存。
- 选中 GIF 的逐帧控制、倍速、循环开关、离屏恢复语义均保留；循环边界可在未选中时自动回到原生播放。
- `item.animate=true` 时忽略已保存的非 0 时间戳（从 0 原生播放），避免重开场景时几十个 GIF 同时落入精确路径。

### 3.2 360p / 15 fps 低清 GIF 代理（CPU 再降约 3 倍）

原生 1080p GIF 解码虽把 GPU/内存/帧率修好，但 30 个 24fps GIF 仍需约 2.5 核 CPU。新增按需低清代理：

- Rust 新端点 `GET /media/<id>?proxy=360`：用现有 FFmpeg（`media::ffmpeg()`）生成 360 宽、15 fps、128 色 GIF，写到 `%LOCALAPPDATA%\RefBoard\GifProxy-v1\{sha256(content)}-360.gif`；最多 3 个并发生成（低于正常优先级）、20 s 超时、内容哈希缓存、单飞合并、512 MiB 预算淘汰、损坏缓存自愈；无 FFmpeg 时返回错误，UI 永久回退原图。
- `GifPlayer` 在显示长边 ≤ 420 设备像素（约等于概览格子）时，后台 `fetch(...?proxy=360)` 取小文件作为 `Blob`/objectURL；热缓存约 120 ms 内直接以代理起播，冷缓存先原图起播，代理就绪后在下一次循环边界无缝切换。**放大超过阈值时，画面内可见的 GIF（最多 4 个；超出时优先选中/鼠标下/靠中心，见第 12 条）在滚轮停下后于循环边界切回原始高清**；其余（离屏或超出 4 个的）继续保持代理，避免同时加载/解码过多 1080p 动态图造成缩放卡顿。暂停、逐帧、倍速、导出时均切回原始高清 GIF。视频的小图/画面外 480p 代理见第 13 条。未选中 GIF 恢复播放时从 0 重播，避免批量重建 decoder。
- 新增 `GET /media/<id>?meta`：返回 GIF 的 `{times,duration,loops,width,height}` JSON（约 358 B），替代启动时下载/解析 30 个 6 MB 原图（约 158 MB）；`?meta` 与旧 `gifTimeline` 在 30 个语料上逐项一致。
- 导出/剪贴板仍从原 GIF 解码当前逻辑帧（`gifExportFrames`，1920×1080），不会把 360p 代理写进导出结果。概览 JPEG 预览允许使用代理。

### 3.3 视频与全局调度

- 选中视频不再立刻跑 FFprobe；只有按 `,`/`.` 逐帧时才加载 `?frames` 时间线，避免点击就卡住并读取整段视频。
- 只给当前选中的视频注册 `requestVideoFrameCallback`；其余视频靠 `timeupdate`/`seeked`，减少 24 路视频的每帧 JS 回调。
- 视口裁剪带滞回：媒体移出视口达到约 35% 视口边距才暂停；重新进入视口才恢复；轻微缩放/平移不抖动。GIF 未被选中且恢复播放时从 0 原生重播；选中项保持位置精确续播。
- 页面隐藏/最小化时立即暂停所有视频、冻结 GIF、释放 decoder；`visibilitychange` 用同步处理而非依赖被挂起的 rAF。
- 视频离屏自动暂停并在回到视野后继续；当前选中项保持活动。

### 3.4 Rust I/O 与协议

- `.rboard` 内嵌素材改为只读共享句柄 + `FileExt::seek_read` 定位读取（`Source::Shared`），**零共享锁、零游标竞争**；旧 `Board` 路径（转换视频）也在短锁内复制句柄后无锁定位读。
- 打开 `.rboard` 不再把整个归档复制到临时文件：共享打开时直接得到只读快照（实测 32 MiB 场景打开 0.25–0.78 ms，旧方式 24.6–87.8 ms）；遇到写者占用自动回退旧快照。
- 保存时若 Windows 的 `MoveFileExW` 因旧读取句柄拒绝覆盖，依次尝试 NTFS POSIX rename（原子换名，旧句柄继续读旧内容）与备份替换回退，保证“打开时仍可覆盖保存”。
- GIF poster 改增量读首帧（30 个真实 GIF 共约 3.5 MB，旧路径约 120 MB）。
- 新增 `?meta` 时间线与 `?proxy=360` 代理的并发控制、缓存与校验；`trim_cache` 同时清理代理缓存。
- 构建/分发侧：`vendor/webview2-com-sys` 内嵌官方 x64 `WebView2Loader.dll` 并运行时解析入口；`RefBoard.exe` 不再导入或依赖外置 DLL，GNU/MSVC 均只产出单个 exe；发布包只含 exe、README、PERFORMANCE。

## 4. 实测结果

### 4.1 真实应用（WebView2，1159×708）——最终 exe

| 场景 | 指标 | 优化前（0.1.11 基线） | 优化后 | 变化 |
| --- | --- | ---: | ---: | --- |
| 30×1080p GIF（热代理） | steady rAF | 2.7 fps（p95 383.9 ms） | **60.0 fps（p95 16.8 ms）** | 22.2× |
| 30×1080p GIF（热代理） | interact rAF | 2.7 fps | **60.0 fps（p95 16.9 ms）** | 22.2× |
| 30×1080p GIF（热代理） | CPU 平均 | 32.70% | **12.74%** | -2.57× |
| 30×1080p GIF（热代理） | GPU 平均 | 90.43% | **25.65%** | -3.53× |
| 30×1080p GIF（热代理） | 工作集均值 / 峰值 | 15,555 / 17,182 MB | **474.7 / 484.2 MB** | -32.8× / -35.5× |
| 30×1080p GIF（热代理） | 主线程 Task | 22,079.8 ms / 53.7% | **691.9 ms / 5.2%** | -31.9× |
| 30×1080p GIF（首次冷缓存） | steady / interact fps | — | 43.9 / 25.2（steady2 57.4） | 首次生成代理 |
| 30×1080p GIF（首次冷缓存） | CPU / GPU / WS 均值 | — | 39.09% / 5.53% / 666.5 MB（峰 735.2） | 生成结束后切热路径 |
| 24×1080p H.264（3 次复测） | steady / interact rAF | 30.0 / 59.4 fps（p95 33.5 ms） | **30.0 / 59.4 fps（p95 33.5 ms）** | 持平（视频为 30fps 源） |
| 24×1080p H.264（3 次复测） | CPU 平均 | 12.31%（复测 23.96%） | **19.95 / 20.57 / 17.32%（均值 19.28%）** | 基本持平（波动） |
| 24×1080p H.264（3 次复测） | GPU decode | 83.02%（复测 84.32%） | **84.81 / 86.30 / 83.76%（均值 84.96%）** | 基本持平 |
| 24×1080p H.264（3 次复测） | 视频丢帧 | 0.59% | **1.42 / 1.33 / 1.11%（均值 1.29%）** | 仍 <1.5%，画面流畅 |
| 24×1080p H.264（3 次复测） | 工作集均值 | 917.4 MB（复测 930.7） | **943.9 / 954.7 / 930.6 MB** | 基本持平 |
| 54 项混播（热代理） | steady rAF | 1.7 fps（p95 2116.5 ms） | **30.0 fps（p95 33.6 ms）** | 17.6× |
| 54 项混播（热代理） | interact rAF | 2.3 fps | **59.4 fps（p95 16.9 ms）** | 25.8× |
| 54 项混播（热代理） | CPU / GPU 平均 | 29.75% / 88.25% | **27.14% / 86.75%（decode 85.55%）** | CPU 略降 |
| 54 项混播（热代理） | 视频丢帧 | 40.18% | **1.53%** | -26.3× |
| 54 项混播（热代理） | 工作集均值 / 峰值 | 16,021 / 18,280 MB | **1,042.3 / 1,049.8 MB** | -15.4× / -17.4× |
| 54 项混播（热代理） | 主线程 Task | 20,362.9 ms / 44.6% | **1,129.2 ms / 8.4%** | -18.0× |
| 54 项混播（首次冷缓存） | steady / interact fps | — | 26.6 / 24.5（steady2 28.6） | 首次生成代理 |
| 54 项混播（首次冷缓存） | CPU / GPU / WS 均值 | — | 46.01% / 84.86% / 1,301.0 MB（峰 1,324.9） | 视频丢帧仍仅 1.31% |
| 30×1080p H.264 | steady / interact fps | 无同场景基线 | 33.0 / 59.1 fps（p95 33.5 ms） | 从 3 次重复运行得到 |
| 30×1080p H.264 | GPU decode / 丢帧 | — | 99.96% / 11.47% | 接近 NVDEC 上限 |
| 36×1080p H.264（附加） | steady rAF / 丢帧 | 38.3 fps / 36.41% | 37.7 fps / 36.18% | 硬件上限，未改善 |
| 36×1080p H.264（附加） | CPU / GPU decode | 22.97% / 99.97% | 30.47% / 99.93% | 基本持平（读数波动） |

视频 CPU 的补充说明：视频路径本身没有引入新增解码；首轮基线 12.31% 是低值异常。用基线 exe 复测一次得到 **23.96%**（GPU decode 84.32%、丢帧 0.59%、主线程 7.0%）；优化版同场景连续 3 次为 **19.95 / 20.57 / 17.32%**，平均值 19.28%，低于基线复测值。三次复测的参数与报告分别为 `app-after-videos.json`、`app-after-videos-r2.json`、`app-after-videos-r3.json`；基线复测为 `app-baseline-videos-r2.json`。主线程 Task 也从 4.8–7.0% 降到 4.7–5.4%。

冷/热缓存说明：冷缓存时 30 个代理由 FFmpeg 后台生成（最多 3 并发，完成后缓存共 30 个文件、6,070,219 B，平均每个约 202 KB；旧原图 157.7 MB）。生成期间先播放原图，因此冷跑会出现 360p 与 1920p 混合、CPU 短暂升至 39–48%、interact 出现 146–200 ms p95；代理生成完毕并切源后，稳态回到 60 fps、CPU 12.74%。第二次打开即为热缓存路径。若系统没有 FFmpeg，则永久回退原生 1080p 播放（60 fps、GPU 3.7%、内存 824 MB，但 CPU 约 44%）。

### 4.2 同源 Chromium（Edge 159）对照

| 场景 | 指标 | 基线 | 优化后（最终 CSS） |
| --- | --- | ---: | ---: |
| 30×1080p GIF（1264×781） | steady / interact fps | 2.2 / 2.6 | **60.0 / 60.0** |
| | steady rAF p95 | 966.8 ms | **16.8 ms** |
| | CPU / GPU 平均 | 36.41% / 94.12% | **12.86% / 24.28%** |
| | 工作集均值 / 峰值 | 11,902 / 13,856 MB | **718.8 / 828.8 MB** |
| 4×1080p GIF（缩放性对照，原生未代理） | steady fps / CPU / WS | 20.7 fps / 25.6% / 2,820 MB | **60.0 fps / 5.1% / 653 MB** |
| 24×1080p H.264 | steady fps / CPU / GPU decode / dropped | 30.0 / 23.24% / 82.15% / 1.26% | **30.0 / 24.26% / 82.99% / 1.18%** |

不使用 360p 代理、仅原生 1080p `<img>` 时，Edge 30 GIF 为 **59.4 fps / CPU 44.4% / GPU 3.66% / 工作集 824 MB**，interact 34.5 fps；代理方案把 CPU 降到 12.9%、interact 提到 60 fps，GPU 为 24.3%（仍远低于基线 94%）。这是有意的 CPU↔GPU/画质取舍：概览小尺寸优先 CPU 与交互流畅，放大/精确操作自动切回原图。`will-change`/`contain` CSS 提示经对照会增加视频 CPU，最终已移除，`style.css` 与基线保持一致。

### 4.3 微基准与功能验证

- `.rboard` 32 MiB 打开：旧快照复制 24.6–87.8 ms → 共享句柄 0.25–0.78 ms；加载中覆盖保存留旧 Reader 读旧字节、新打开读新字节（测试覆盖）。
- 真实场景加载（App 探针 loadMs）：30 GIF 1079 → 714 ms（冷缓存 844）；24 视频 1083 → 872 ms；混合 1512 → 1117 ms（冷缓存 1428）。
- GIF poster 首帧：30 个真实 GIF 首帧共约 3.5 MB（旧每项固定 4 MiB，共约 120 MB）。
- GIF 代理（gif-01，6.27 MB）：冷生成 1.49–1.98 s，热命中 0.148–0.323 ms，输出 140,817 B（44.5× 小）。
- `?meta`：gif-01 358 B / 4.7 ms；30 个 GIF 合计 10.7 KB（原图 157.7 MB）；Rust 与 JS 时间线 30/30 一致。
- Rust 单测：**56 passed / 0 failed / 5 ignored**（`cargo test --release --locked`；含 FFmpeg/FFprobe 的 ignored 项）；日志 `D:\UGit\RefBoard-bench\reports\v016-test.log`。新增覆盖：`framecrc` 时间线解析、`showinfo` 回退解析、「统一尺寸」等比适配、转换编码器选择（libx264 优先 / h264_mf 回退）、按 FFmpeg 能力生成格式列表、CF_HDROP 文件列表编码与剪贴板文件名清理/去重。
- Edge 功能测试：`functional.mjs` **21/21 PASS**（代理起播、放大切回原图、缩小切回代理、暂停/逐帧/seek/倍速/循环、离屏与恢复、导出原分辨率、保存序列化、addAssets 尺寸）；结果 `reports/functional-results.json`。
- 真实 App 功能测试：`app-functional.mjs` 在最终 exe 上 **10/10 PASS**（30 个 GIF 全部原生+360p 代理、0 decoder；暂停精确帧 1920×1080；逐帧 +1；seek 目标帧；取消选中回原生代理；放大到原图 1920×1080、缩回代理；离屏全部 inactive 且不改变 paused、无 decoder；fit 恢复；代理播放期间导出 PNG）；结果 `reports/app-functional-results.json`、截图 `reports/app-functional-screenshot.jpg`、导出样例 `reports/app-functional-export.png`。
- 反馈修复回归：`app-fixes-test.mjs` 在无 FFprobe、仅含单个 exe 的干净目录中 **4/4 PASS**（24 视频场景：选中视频时时间线尚未加载→逐帧按需加载 180 帧；前进/后退各一帧；无 FFprobe/缺 DLL 报错；统一尺寸 300×100 目标下 100×300→33.33×100、200×200→100×100）。结果 `reports/app-fixes-results.json`、控制台 `reports/app-fixes-console.txt`。
- FFmpeg 转换回归：`app-convert-test.mjs` 在真实 App 中打开含 AVI 的场景 → 点击转换先弹出格式选择框（未开始转换）→ 选 MOV 时确认按钮变为「转换为 MOV」→ 取消后素材不变 → 确认默认 MP4 得到 1920×1080 / 6 s MP4 并播放（`currentTime` 正常推进）→ 再选 GIF 得到 90 帧动画；10/10 通过。`app-convert-image-test.mjs` 验证图片选项 PNG/JPEG/BMP 与三种输出；`app-convert-webm-test.mjs` 用支持 VP9/Opus 的 FFmpeg 验证 WebM 选项、转换与播放。结果 `reports/app-convert-results.json`、`app-convert-image-results.json`、`app-convert-webm-results.json`，对话框截图 `reports/app-convert-dialog.jpg`。
- 剪贴板回归：`app-clipboard-test.mjs`（30 GIF）**10/10**、`app-clipboard-media-test.mjs` 视频 **4/4** / 图片 **4/4**。覆盖：普通多选复制粘贴、写入未完成时 Ctrl+V 与菜单粘贴、写完后再粘贴、连续两次复制只粘贴最新选择、外部文字、外部图片、剪切后立即粘贴。结果 `reports/app-clipboard-results.json`、`app-clipboard-videos-results.json`、`app-clipboard-images-results.json`。
- 系统剪贴板回归：`app-clipboard-system-test.mjs` 对 GIF、视频、图片各 **4/4**：通过 `System.Windows.Forms.Clipboard` 确认 `ContainsFileDropList=true`、`ContainsImage=false`，文件列表中的真实素材文件名/大小与所选素材一致。结果 `reports/app-clipboard-system-{gifs,videos,images}-results.json`。
- 跨窗口剪贴板：`app-clipboard-cross-test.mjs` **4/4**：两个 RefBoard 窗口共享同一 WebView2 浏览器；在 A 窗口复制 2 个 GIF，在 B 窗口按 `Ctrl+V` 得到 2 个真实 GIF（字节数一致、原生动画播放）；A 再复制其他素材并退出后，B 中已粘贴的 GIF 仍可读取。纯文字复制：`app-clipboard-text-test.mjs` **2/2**（外部为文字、无位图；同窗口精确复制卡片）。结果 `reports/app-clipboard-cross-results.json`、`reports/app-clipboard-text-console.txt`。
- 菜单布局回归：`app-menu-test.mjs` **5/5**（添加文件 / 嵌入应用窗口 / 网页链接 / 文字说明；添加视频与 Ctrl+Shift+V 已移除；嵌入应用窗口显示新快捷键 `Ctrl+Shift+W`）；截图 `reports/app-menu-add-submenu.jpg`、`reports/app-embed-picker.jpg`。结果 `reports/app-menu-results.json`。
- 窗口嵌入回归（实时画面/捕获方式；测试选择器切到「实时画面」）：`app-embed-test.mjs` **17/17**；选择器滚动与完整窗口名 `app-embed-picker-scroll-test.mjs` **4/4**（截图 `app-embed-picker-scroll-top.jpg`、`app-embed-picker-scroll-bottom.jpg`）；`app-embed-browser-test.mjs`（Microsoft Edge 本地页面）**5/5**；保存/重开 `app-embed-persist-restore.mjs` **4/4**；性能 `app-embed-perf-test.mjs`：900×600 动画 Edge 窗口 **23.3–25.3 帧/秒**、单核 CPU **17.2–19.8%**、工作集 **55.1–56.6 MB**（多次运行）；1600×900 动画 Edge 窗口 **19.3 帧/秒**、单核 CPU **32.3%**、工作集 **60.3 MB**（`app-embed-perf-large-results.json`）。截图 `reports/app-embed-live.jpg`、`app-embed-resized.jpg`、`app-embed-closed.jpg`、`app-embed-browser.jpg`、`app-embed-browser-resized.jpg`、`app-embed-export.png`。结果 `reports/app-embed-results.json`、`app-embed-browser-results.json`、`app-embed-persist-results.json`、`app-embed-perf-results.json`、`app-embed-perf-large-results.json`、`app-embed-picker-scroll-results.json`。
- 直接放入窗口（原生 SetParent）回归：`app-embed-direct-test.mjs`（真实 Edge 窗口）**10/10**；`app-embed-fallback-test.mjs` **7/7**。截图 `reports/app-embed-direct.jpg`；结果 `reports/app-embed-direct-results.json`、`app-embed-fallback-results.json`。覆盖：原生子窗口父级/样式、真实内容渲染（WGC 亮度校验）、移动/缩放逐像素同步、点击输入传递、对话框隐藏/恢复、删除后恢复原矩形/样式、退出恢复、最小化自动回退捕获、双向模式切换。
- 嵌入快捷键与叠放层级回归：`app-embed-layer-shortcuts-test.mjs` **33/33**（真实 Edge 窗口 + WGC 截屏取色）：快捷键唯一/新键位、`Ctrl+Shift+W` 打开选择器；两个重叠卡片点击分别置顶；**点击空白取消选择后最后选中的卡片仍在上层**（两次不同卡片验证）；**选中注释框后点击空白仍保持置顶**；Shift 多选新卡片置顶、点击已选卡片提升；标题栏层号高于选中卡片且命中正确；选中蓝卡裁切盖过原生 Edge、未选中且层级更低的橙卡位于原生窗口下方；注释标题高于标题栏并裁切盖过原生窗口；**原生窗口贴边**（初态 `[310,265,500,310]`、拖动后 `[210,245,500,310]`，与卡片逐像素一致）；**右键打开菜单时嵌入应用仍可见**、菜单交集全部在 occluders；**左键点菜单外 / 左键点「锁定窗口」子菜单后应用不消失**；右键标题栏菜单含快捷键；拖动标题栏与原生窗口逐像素同步；1.35× 缩放时标题栏仍为 26 CSS px/27px 间距；`Ctrl+Alt+C`/`Ctrl+Alt+D` 往返切换；重叠时 `GetWindowRgn` 为 `COMPLEXREGION`、恢复后为 0。截图 `reports/app-embed-layers-overlap.jpg`、`app-embed-menu-open.jpg`、`app-embed-layers-title-header.jpg`、`app-embed-layers-title-native.jpg`、`app-embed-layers-after-drag.jpg`；结果 `reports/app-embed-layer-shortcuts-results.json`。
- 层序持久化回归：`app-layer-persist-save.mjs` + `app-layer-persist-restore.mjs` **3/3**：点击较低卡片置顶 → 点击空白取消选择（仍在上层）→ 保存 → 重开场景，卡片仍压着另一张（`layerOrder` 恢复）；重开后点击空白仍保持；再点另一张卡同样置顶并在取消选择后保持。结果 `reports/app-layer-persist-results.json`。
- 非等比缩放与重置图像比例回归：`app-stretch-aspect-test.mjs` **19/19**（真实鼠标 + Edge）：卡片内部 Ctrl+左键仍为旋转；旋转 58° 的卡片在四角手柄上 Ctrl+左键进入 `stretch`，沿自身轴精确拉伸（预期 `433.14×179.58`、实测一致；对角误差 `0.000002px`、角度不变、比例 1.5→2.41）；无 Ctrl 手柄拖动仍等比；未旋转图片 Ctrl+手柄独立改变宽高；「图像 → 尺寸」含「重置图像比例」；多选重置后两张图片恢复 4:3，中心/面积/角度保持，toast「已重置 2 项图像比例」；直接嵌入卡片贴边 `[390,380,420,280]`、选中时四角手柄挖孔 `GetWindowRgn=COMPLEXREGION`、0.6× 相机缩小后卡片 `[465.8,369.6,252,168]` 对应原生 `[466,370,252,168]`、Ctrl+拖角非等比（`490×305`）且原生窗口同步 `[390,380,490,305]`；重置后恢复 3:2、面积保持且原生窗口同步 `[398,375,473,316]`；无图像选择时禁用；删除后外部窗口恢复。截图 `reports/app-stretch-aspect.jpg`、`app-stretch-embed.jpg`；结果 `reports/app-stretch-aspect-results.json`。
- GIF 放大与视频混播回归：`app-gif-zoom-focus-test.mjs` **10/10**（真实 App + 真实鼠标滚轮）：steady 60fps；三段连续放大 60/57.2/60fps、p95 ≤17.0ms、0 longtask；9 个可见 GIF（长边 534>420）时 4 个切 1920 原图、其余 5 个保持 360p 代理；放大到可见 2 个/1 个时全部为 1920 原图；选中原本代理的可见 GIF 后进入 4 槽、被挤出的旧项回代理；hidden 项不留原图；fit 后 30 个全回代理。`app-zoom-visible-media-test.mjs` **8/8**（30 GIF + 24 视频，视频代理就绪）：总览 GIF 与视频均为低清代理（视频 480×270）；放大到可见 2 GIF +2 视频时 2 个 GIF 均 1920 原图、2 个视频均切回 1920×1080 原文件播放；更深放大 1 GIF +1 视频同样；zoomin 58.7/58.4/53.0fps、0 longtask；缩放段视频掉帧 0.66%、全程 0.24%（最初版本 zoomin3 为 24%）。`app-zoom-playback-probe.mjs` 修复前/后数据见第 12 条。结果 `reports/app-gif-zoom-focus-results.json`、`app-zoom-visible-media-results.json`、`app-zoom-visible-media-console.txt`、`app-gif-zoom-focus-console.txt`、`app-zoom-probe-*.json`；截图 `reports/app-gif-zoom-focus.jpg`、`app-zoom-visible-media.jpg`、`app-zoom-visible-media-deep.jpg`。
- 视频低清代理回归：`app-video-proxy-test.mjs` **10/10**（24×1080p）：总览 24 个全 480×270 代理播放；滚轮放大到 9 个可见时全部切 1920×1080 原文件（时间保持、播放中），15 个离屏保持代理；继续放大到 4 个可见全部原文件、20 个离屏代理；fit 后 24 个回 480p 代理；选中/取消选中小视频往返原文件/代理并保持时间；代理播放中 `videoExportFrames` 取到 1920×1080 原帧、PNG 导出成功。`app-video-proxy-fallback-test.mjs` **2/2**：模拟 FFmpeg 不可用，24 个代理失败但 24 个视频继续以原文件 1920×1080 播放，无首帧占位、无 media error。`app-fixes-test.mjs` **4/4**：选中视频（切原文件）逐帧时间线 180 帧、前后步 ±1 帧正常，统一尺寸保持。冷缓存冒烟：清空 VideoProxy-v1 后 24 个代理约 16.2s 全部就绪（总约 22s），期间全部播放；热缓存约 1ms 命中；24 个代理共 6.91 MB。结果 `reports/app-video-proxy-results.json`、`app-video-proxy-fallback-results.json`、`app-video-proxy-smoke.json`、`app-video-proxy-console.txt`、`app-video-proxy-fallback-console.txt`；截图 `app-video-proxy.jpg`、`app-video-proxy-fallback.jpg`。
- GifPlayer Node 模拟单测 49/49；真实 Edge 3 GIF 冒烟通过（无 decoder/objectURL 泄漏、rAF≈60、`?meta` 优先、`?proxy=360` 未产生整段原图请求）。
- 真实 App after 矩阵 7 场全部 exit 0，原始报告见 `D:\UGit\RefBoard-bench\reports\app-after-matrix.json`；视频 3 次复测与基线复测见上。
- **打包验证：见 §6；最终 zip 解压后是“仅单个 exe + 文档”的目录，直接启动、视频逐帧、统一尺寸与 30 GIF 热代理播放均已验证。**

## 5. 已知边界

- **36 个 1080p 视频**已达到 GTX 1060 的 NVDEC 上限（GPU VideoDecode 100%、丢帧约 36.4%）；这是硬件解码吞吐限制，不是 JS/GIF 路径。24 个 1080p 视频稳定 30 fps、丢帧约 1.1–1.4%；30 个视频丢帧 11.5%，取决于显卡/驱动与源帧率。这些视频场景相对基线保持同水平。
- **冷缓存 GIF 代理**需要 FFmpeg（约 15–25 s 生成 30 个，期间先播放原图，CPU 较高且交互可能掉帧）；代理生成后缓存复用（热启动 CPU/GPU 显著下降）。未安装 FFmpeg 时自动回退原生 1080p 播放：仍是 60 fps、GPU 很低、内存很低，但 CPU 约等于原生解码成本。
- **非 1× / 暂停 / 逐帧 / seek** 仍使用 `ImageDecoder` 精确路径，选中单个大 GIF 精确播放时有一定内存/CPU 成本（最多一项；未选中/离屏会释放 decoder）。
- 大画板（≥64 项）默认静态首帧是原有设计；用户选中后按 K 可播放。
- 实测为单机、非隔离环境下的观测值；CPU 读数受后台进程和硬件调频影响，视频重复运行有 ±3–5 个百分点波动，因此同时给出了重复测量与基线复测。不同 CPU/GPU、GIF 帧率与分辨率会改变绝对数值，但每帧成本与内存的改善方向一致。
- GIF 代理为 360 宽 / 15 fps / 128 色，概览（约 180–200 px 显示）足够清晰；放大停下后，可见 GIF（最多 4 个；超出时选中/鼠标下/靠中心优先）在下一循环边界切回原图，离屏或第 5 个及之后的可见 GIF 保持代理（放大后略软）；连续滚轮缩放期间不中途加载原图。视频小图（长边 ≤420 设备像素）/画面外使用 480 宽 H.264 代理，放大可见或选中时用原文件；不做插值超分。
- 视频代理需 FFmpeg（与 GIF 代理相同）；冷缓存第一次需后台转码（24×1080p 约 16–22s，最多 3 个共享低优先级槽，期间原画质播放），失败/无编码器时自动回原文件；代理固定 480 宽、保持原帧率/时间戳，H.264 8-bit；当前选中的视频保持原文件以便逐帧/精确导出；未进入视野的离屏视频不生成代理。启用代理后，第 4 节 24/36/48/54 项视频整机基准（全 1080p 原文件解码）为旧测量，本次未重跑。
- 视频逐帧时间戳优先使用有效的 FFprobe；FFprobe 缺失或损坏时自动改用 FFmpeg（`framecrc` → `showinfo`），只需 FFmpeg 即可，不会弹出系统缺 DLL 对话框；两者都不可用时只显示 toast 提示。
- 单 exe 首次运行会把内嵌的 `WebView2Loader.dll`（160,880 B，与服务商 0.39.1 官方 x64 版本一致）释放到 `%LOCALAPPDATA%\RefBoard\Runtime\WebView2Loader-0.39.1.dll`；如果 exe 旁已有可加载的旧 DLL，则优先使用旧 DLL。目标机器仍只需系统级 WebView2 运行时。

## 6. 交付与打包

- 可执行文件：`D:\UGit\RefBoard\target\release\RefBoard.exe`（4,668,928 B，SHA-256 `37762C9C717AE81169863F406062BE656CF993651653AA7F1D1DD8ECACBA787C`）；**单文件，导入表已无 `WebView2Loader.dll`**。
- `WebView2Loader.dll` 不再单独分发：其 160,880 B 官方 x64 数据内嵌在 exe 中，并在首次运行时释放到 `%LOCALAPPDATA%\RefBoard\Runtime\WebView2Loader-0.39.1.dll`（实测该文件 SHA-256 `86545B66CDB0603BC26B626FB9AD610CB6E71F28D468F5EA66DF23B03DDA96D5`）；`build.rs` 不再复制 DLL。
- 分发包：`D:\UGit\RefBoard\dist\RefBoard-v0.1.16-windows-x64.zip`，**仅含 `RefBoard.exe`、`README.md`、`PERFORMANCE.md`**；压缩包与可执行文件的 SHA-256 记录在同目录 `SHA256SUMS.txt`（并见最终交付消息）。
- 打包验证：新 zip 解压至仅含上述 3 个文件（无 DLL）的干净目录后直接启动：WebView2 正常创建、自动释放内嵌 loader、CDP 可连接；24 视频场景 `app-fixes-test` **4/4**、30 GIF 热代理场景 `app-functional` **10/10**。另在启动前仅含 `RefBoard.exe` 一个文件的 `single-exe-test` 目录完成相同 4/4 + 10/10 验证；结束后进程树均干净退出、无残留。

## 7. 如何复现

构建与测试：

```powershell
$env:Path = "D:\UGit\llvm-mingw-20260602-ucrt-x86_64\bin;D:\UGit\RefBoard-bench\tools;$env:USERPROFILE\.cargo\bin;$env:Path"
cargo test --release --locked
cargo build --release --locked
```

压测脚本与原始数据在 `D:\UGit\RefBoard-bench`（`scripts/`、`scenes/`、`reports/`、`docs/benchmark.md`）。真实 App 运行示例：

```powershell
$node = "C:\Users\Administrator\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\node\bin\node.exe"
& $node D:\UGit\RefBoard-bench\scripts\app-bench.mjs run `
  --exe D:\UGit\RefBoard\target\release\RefBoard.exe `
  --scene scenes/stress-gifs.rboard --tag app-after-gifs-warm --scenario gifs
```

代理缓存在 `%LOCALAPPDATA%\RefBoard\GifProxy-v1`，可安全删除（只影响首次重播的代理生成时间）。

## 8. 主要改动文件

- `ui/playback.js`：混合 GIF 播放、代理/原图自适应、`?meta` 时间线、精确控制状态机；`retarget(item, zoom, dpr, allowOriginal)` 第四参数让隐藏/超出名额的 GIF 在大缩放下强制保持 360p 代理，同时保留直接 `retarget(1000)` 的原有行为。
- `ui/board.js`：离屏/窗口隐藏调度（带滞回）、视频 lazy ffprobe/rVFC、GIF 导出原图、GIF 尺寸与代理 retarget、`detailGifIds()` 可见集合高清策略（≤4 个全部高清；>4 个按选中 > 鼠标下 > 离视口中心最近取前 4）与滚轮缩放期间延迟切换（`zoomBusyUntil`/`zoomIdleTimer`，停轮 200ms 后 settle）、滚轮锚点 `mouse` 更新、**视频 480p 代理调度**（`requestVideoProxy`/`switchVideoSource`：小图或离屏→代理，放大可见/选中→原文件；保存时间/播放状态/倍速/循环/静音/音量；代理失败回原文件；`videoSeen` 避免从未可见项生成；`videoOriginalAspect`）、`videoExportFrames()`（代理播放时按当前时间取原帧覆盖导出；`?frame=`）、播放视图状态、转换格式选择/确认对话框、复制改为真实素材文件剪贴板（内部剪贴板 + 剪贴板序列号判定，无截图）、移除「添加视频」、新增嵌入应用窗口卡片（可滚动/完整名称的窗口选择器、筛选/刷新、直接放入/实时画面模式选择、回环流 `fetch` 解析到 `<canvas>`、离屏暂停、窗口大小与比例同步、最小化/关闭状态、保存重开重连、导出用最近帧、原生子窗口矩形同步/标题条拖动/模式切换菜单、持久 `stackOrder` 置顶/点击顺序/取消选择不回落、世界层直接嵌入标题栏、原生窗口裁切区域收集（贴边矩形、自身四角手柄挖孔、菜单矩形遮挡；菜单不再隐藏原生窗口）、嵌入快捷键、Ctrl+四角手柄非等比缩放 `stretch`、`sourceAspect`/`resetAspect` 重置图像比例与按轴保留缩放系数的 `setEmbedSize`）；`ui/style.css`：格式选项卡片、嵌入卡片、世界层直接嵌入标题条与模式选择、可滚动窗口选择器；`ui/index.html`：CSP 允许 `127.0.0.1` 回环的 `connect-src`。
- `src/embed.rs`（新增）：窗口枚举与进程名（含最小化窗口的恢复尺寸）、WGC 捕获/帧池重建/尺寸事件、D3D11 纹理下载、原生分辨率 WIC JPEG 编码（质量 92、最大边 2560）、约 30 fps 节流、回环 HTTP multipart 实时流（随机端口/token、多观看者、CORS）、最小化/关闭检测、临时文件清理、`/embed/<id>` 帧读取；`src/direct.rs`（新增）：`SetParent` 原生嵌入/恢复（原 parent/style/exstyle/placement、恢复前清除区域）、窗口矩形同步、`SetWindowRgn` 裁切高优先级 DOM 层、可见原生窗按有效层级排序、显示隐藏、关闭/脱离 watcher；`src/main.rs`：`embedList/embedStart/embedStop/embedActive/embedDirectStart/embedDirectStop/embedDirectRect` 命令（矩形携带 `z` 与遮挡矩形）、`EmbedStarted/EmbedSize/EmbedClosed/EmbedMinimized` 事件、退出/加载时恢复直接嵌入窗口、`loaded` 携带 `layerOrder`；`src/scene.rs`：`Scene.layerOrder` 持久化卡片层序；`src/media.rs`：`/embed/<id>` JPEG 响应。
- `src/clipboard.rs`（新增）：Win32 CF_HDROP 写入真实素材文件、CF_UNICODETEXT 文字复制、剪贴板序列号、临时文件安全命名/去重、7 天清理；`src/main.rs`：`copyMedia` 后台任务、`pasteFiles` 按序列号区分内部素材与 CF_HDROP 文件、`ClipboardCopied/CopyFailed` 事件。
- `src/proxy.rs`（新增）：GIF 代理生成/缓存/并发控制/trim；**视频代理**（`render_video`、480 宽 H.264、libx264/h264_mf 选择、AAC、faststart、`VideoProxy-v1` 缓存/单飞/3 槽/120s/trim、按扩展名校验缓存、video profile 测试）；`src/media.rs`：`?meta`、`?proxy=360`、**`?vproxy=480`（mp4 + HEAD/Range）**、**`?frame=<秒>`（原视频按时间取 PNG）**、共享句柄定位读、poster 增量读、FFprobe 验证与 FFmpeg 帧时间回退、`REFBOARD_FFMPEG` 覆盖；`src/preview.rs`/`src/preview/formats.rs`：`frame_at`（在原 `first_frame` 上增加按时间 seek）；`src/scene.rs`：零拷贝打开、可覆盖保存、统一尺寸等比适配；`src/preview.rs`：trim 代理；`src/tests.rs`：新测试；`src/main.rs`：`mod proxy`、调试/GPU 参数透传、关闭系统错误弹窗、转换格式目录/能力探测/编码器回退、MP4/MOV/MKV/WebM/GIF 与 PNG/JPEG/BMP/WebP 输出；`README.md`、`PERFORMANCE.md`、`.github/workflows/release.yml`。
- `vendor/webview2-com-sys`（新增）：内嵌 WebView2Loader、运行时解析 5 个入口；`Cargo.toml` 新增 `[patch.crates-io]` 与 `Win32_System_Diagnostics_Debug` feature；`Cargo.lock` 仅把 `webview2-com-sys` 指向本地路径；`build.rs` 不再复制 `WebView2Loader.dll`。
- 本轮 `ui/board.js`、`ui/playback.js`、`README.md`、`PERFORMANCE.md`，以及 Rust `src/proxy.rs`、`src/media.rs`、`src/preview.rs`、`src/preview/formats.rs` 有改动；`Cargo.toml`/`Cargo.lock` 相比初版优化有上述最小改动。
