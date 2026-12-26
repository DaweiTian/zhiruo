# components/

## Microphone Selection

`AudioRecorder.tsx` accepts an optional microphone device ID from
`RecordingStartPayload`, records from that device when available, falls back to
the system default when unavailable, and asks main to stop if the stream ends
mid-session.

React 组件目录，包含应用级组件与 `ui/` 组件库。

## 子目录

### `ui/`

基于 shadcn/ui 与 Radix UI 的基础组件集合。

## 文件

### `AudioRecorder.tsx`

后台无头录音组件，负责：

- 监听主进程的录音开始/停止事件。
- **麦克风保温（`asr.micKeepAlive`，默认开）**：启动/配置变更时预热并跨会话保留`MediaStream` / `AudioContext` / Worklet 管线，下次按键零延迟进入最佳收音（消除冷启动头几秒丢字，电池模式下尤其明显）；关闭则回到每次会话冷启动。会话结束只重置会话态，管线按保温开关决定去留。
- 显式关闭浏览器 AGC / 降噪 / 回声消除（三者均有自适应爬坡），响度由`lowVolumeMode` 固定增益节点决定，首帧即最终增益。
- 在单次会话内保持同一条 `MediaStream` 与 `AudioContext`。
- 经典模式每 30 秒轮转一次 `MediaRecorder` 并发送独立音频 `chunk`。
- 流式模式通过 AudioWorklet 每约 100 ms 发送 Float32 PCM；停止时先 flush 最后一帧再发送 final marker。
- 以 16 kHz `AudioContext` 采样压缩上报 PCM 体积（约 48 kHz 硬件默认的 1/3），设备拒绝自定义采样率时回退默认值；worklet 按实际采样率上报，Rust 侧照实编码 WAV。
- 在 5 分钟上限时自动请求停止会话。
- 向主进程同步音量电平与录音错误。

### `HUD.tsx`

overlay 窗口的待机胶囊（无边框透明窗口，由主进程定位到光标所在屏幕的工作区底部居中、任务栏上方约 48px 处；位置可被用户拖拽改变并由 Rust 持久化）。**0.5.6 解耦**：录音 / 处理 / 成功 / 错误的会话态视觉与取消按钮已拆出到独立的 `SessionHUD.tsx`（下方居中的 `session` 窗口）——本组件**只渲染待机（idle）胶囊**，但仍完整订阅 `overlay-update` / `audio-level`：`statusRef` 供状态机裁决点按语义（latch 停止），音频电平供 latched 静音自动停止判定，会话离开录音态时复位 latch 标记。hold 手势在途时待机胶囊**保持原形态、原位不动**（大胶囊在 session 窗下方居中，两窗同显）。**窗口几何恒定**：overlay 窗口常驻 `tauri.conf.json` 的 280×64，**不随状态缩放**——0.5.3 起彻底移除 renderer 的 `setOverlaySize` / 内容测量 / `scheduleOverlayResize` 路径（状态机也不再发出任何 resize 命令），因为「会话 / 手势进行中改变窗口尺寸」会在 WebView2 上打断指针手势（详见下文根因）。待机胶囊**恒为圆形 mic 钮**（平时 36×36、贴边紧凑 32×32，仅麦克风图标、不显示文字标签——用户拍板）居中于窗口、不被裁切。**按下热区挂在胶囊热区盒上**（外层 `fixed inset-0` 容器为 `pointer-events-none`，交互挂在包住胶囊布局盒的**矩形**热区盒 `hitBoxRef`（= 胶囊外接矩形 + 3px padding）上，承载 `pointerdown` / `dblclick`，contextmenu 由 window 级监听统一拦截）——矩形无圆角，胶囊圆角四角的按下仍有效（0.5.1 防回归意图保留）；盒外的窗口空白**不再是热区**，点击 / 滚轮穿透到下层应用。待机胶囊 `<button>` 只作视觉主体。**胶囊皮肤（设计 4.2）**：`useCapsuleSkin` 为 `pet` 时按钮图形换用 `Pet` 叶精灵（待机窗恒 idle 态），点击热区 / 过渡 / 按压反馈不变；默认 `classic` 与现状一致。**手势后续（move / up / cancel / blur）一律由 window 级监听器驱动状态机**，容器不再直接承载 `pointerup` / `pointercancel`。鼠标事件语义（0.5.15 hover 穿透，取代旧「整窗恒 `set_ignore_mouse_events(false)`」）：胶囊可见矩形（`getBoundingClientRect`，逻辑 px）经 `setOverlayHitRect` 推给 Rust，`mouse.rs` 的 `WH_MOUSE_LL` 全局钩子做悬停检测（**穿透状态下钩子照样看得见鼠标移动**，旧「穿透后 `mouseenter` 不可达、胶囊会永久点不到」的理由不再成立），矩形外 `set_ignore_cursor_events(true)` 穿透、进入矩形 / 手势交互锁（`setOverlayHoverGrab`，pending / holding / dragging / latched / 录音中锁定不穿透直到状态机回 idle）翻回可交互；ignore 标志由该机制**唯一拥有**，组件不再直接写。贴边贴齐位移（`DOCK_TRANSLATE`）挂在热区盒（而非按钮）上，保证热区测量矩形 == 视觉胶囊外接矩形。胶囊为常驻待机启动器：启动后一直显示；状态机 idle →（session 窗显示会话态）→ 回 idle（会话结束本窗始终待机形态，仅托盘「显示悬浮胶囊」可隐藏本窗）。待机胶囊**不设 `title`**（避免悬停弹出原生 tooltip），仅保留 `aria-label`。**胶囊旁软提示（0.12 起，0.19 泛化）**：同一提示位承接两类事件——`inject-fallback`（注入只落剪贴板 / 失败时 Rust 发出，显示「已复制，请手动粘贴 / 注入失败」，4 秒自隐）与 `capsule-hint`（缺 API Key、热键回退等配置类任意文案，5 秒自隐；会话尚未开始时 session 窗不可见，待机胶囊是唯一常驻反馈面）。胶囊右侧绝对定位的小胶囊条——绝对定位不进 flex 行（窗口中心恒留给待机胶囊，不得被挤偏），`pointer-events-none` 不参与 hover 穿透命中。

**待机态（idle）交互（0.5.3 重设计，用户拍板）**：**恒为圆形 mic 钮**（36×36 仅麦克风图标、不显示「按住说话」文字——用户拍板；**贴边吸附时收缩为 32×32 紧凑圆形（贴齐屏幕边），见下方「贴边紧凑形态」**）。**指针按下不再立即开录**——`pointerdown` 只开始一次「手势」，等手势歧义消除后才决定动作：

- **轻点 = 切换（latch）**：短按（松开早于 `HOLD_LATCH_MAX_MS = 500ms`、位移未超 `DRAG_THRESHOLD_PX = 8`）→ 松手时发出 `start-session` 但**不 stop**：胶囊进入持续录音态，说完**再点一下**（此时 overlay status 为 `recording` 且状态机 `latched === true`）→ `stop-session` 正常识别。状态机只多记一个 `latched` 标志（前后端会话状态仍以 Rust `status` 为准）。
- **按住 = PTT 保留**：按下停留满 `HOLD_LATCH_MAX_MS` 且未拖拽 → 进入 `holding` 并 `start-session`，松手 `stop-session`。
- **拖拽 = 只移窗**：位移超过 `DRAG_THRESHOLD_PX` → 进入 `dragging` 跟随指针移动窗口，**全程不启动、也不取消会话**。

指针事件处理与拖拽：

- **根因修复（0.5.2→0.5.3）+ 硬不变量**：旧实现（0.5.2）在 `pointerdown` 就 `start-session`；0.5.3 初版把 `pending` 解耦，但 **holding 阶段（500ms 阈值）仍会 resize**。两者都会让胶囊切换布局并 `set_overlay_size`（Rust `set_size` + `position_overlay` 重锚定），这次**在手势进行中**的窗口尺寸变化打断指针手势（WebView2 表现为 pointercancel / 捕获丢失）——0.5.2 表现为「拖不动 + 闪烁」，0.5.3 表现为「按住大胶囊闪一瞬骤停」。**定稿硬不变量：窗口几何在任何指针手势进行中（pending / holding / dragging）以及任何会话存活期间都不得改变**。实现方式：① 窗口常驻 280×64、renderer 不再 resize；② 状态机命令词汇里没有任何 resize / 重锚定命令（`overlayDrag.test.ts` 的 `window geometry invariant` 组锁定）。拖拽状态机在 `src/lib/overlayDrag.ts` 纯函数模块，HUD.tsx 仅保留薄的命令执行层。
- 由于 overlay 窗口标记为 `WS_EX_NOACTIVATE`，原生 `startDragging` 在某些平台可能无法捕获鼠标；因此采用**指针跟随 + `setPosition` 的自绘位移方案**，移动过程经 `requestAnimationFrame` 节流，释放后才调用 `setOverlayPosition` 持久化。
- 使用 `core:window:allow-outer-position` / `allow-set-position` / `allow-scale-factor` 读取窗口物理坐标、显示器缩放因子，并实时更新窗口位置；`pointerup` 后把最终坐标经 `setOverlayPosition` 交给 Rust 做贴边吸附、工作区钳制与持久化。persist 时**一次性只读测量**胶囊布局盒（`capsuleBoxRef` 的 `offsetWidth/offsetHeight`，逻辑像素）随坐标带给 Rust：吸附为**半隐半现（抽屉式）**——胶囊中线压在屏幕边、一半嵌入屏幕、一半露出（磁性阈值 48 物理像素），而不是按 280×64 窗口外框（否则待机胶囊吸附后会离屏幕边 ~(280-104)/2 ≈ 88px）。测量仅在手势结束后进行，不触发 resize / 重绘回路，不违反手势/会话期几何不变量。
- **防 pointerup 丢失**：`pointerdown` 时通过 `setPointerCapture(pointerId)` 把指针事件锁定到根容器；同时挂载 window 级别的 `pointermove` / `pointerup` / `pointercancel` / `blur` 监听器作为唯一的手势后续通道，并配**看门狗定时器**（仅 `pending` / `dragging` 状态 N 秒无事件则强制复位），确保异常路径不会把状态卡在 `dragging`。
- 选择位移阈值而非专用抓取区，是为了不缩减 PTT 热区、不在胶囊上增加额外装饰，且与系统常见拖拽判定一致。
- 拖拽释放后 Rust 会吸附到屏幕边缘；胶囊本身用 CSS `transition-[opacity,transform,translate,…]` 保持入场 / 形态 / 贴齐位移动效，其中 `pending` / `holding` 阶段显式 `scale-95` 提供跟手的按压反馈，进入 `dragging` 或松手后回弹，吸附动画由窗口位置变化呈现。
- **贴边紧凑形态（用户拍板：胶囊恒为圆形 mic 钮、不显示文字；贴边时图标必须完整在屏内、屏幕边缘刚好托住图标，不得切半）**：待机胶囊常态 **36×36 圆形、仅麦克风图标**（图标 chip `h-5 w-5 rounded-full bg-white/10`；可访问名称始终由按钮 `aria-label` 提供）；`docked && status === 'idle'` 时收成 **32×32**（`DOCK_COMPACT_PX = 32`）。**为何贴边是 32 不是 36**：0.5.4 中线落点使吸附后**窗口中线 = 屏幕边**，屏内可见半区 = 窗口一半——左右 280/2 = 140px 充裕，**上下只有 64/2 = 32px**，故紧凑高度取 32（36 会被上/下贴边裁 4px，乘 DPI 更多）。**贴齐位移**：按 `dockEdge` 叠加 `DOCK_TRANSLATE`（`overlayDrag.ts` 静态类：left → `translate-x-4`、right → `-translate-x-4`、top → `translate-y-4`、bottom → `-translate-y-4`，±16px = 紧凑边长/2），把胶囊**外缘正好压到窗口中线（= 屏幕边）**，整只胶囊连同图标完全落入可见半区，屏幕边缘刚好托住图标；图标距屏幕边恒 6px（≥4px 安全余量，DPI 次像素舍入最多把胶囊外推 1–2 物理像素也切不到图标）。位移类必须排在入场 `translate-y-*` **之后**（twMerge 保留最后写法，贴边位移优先），且**只加在待机 `<button>`**——会话胶囊 268×52 不参与（否则贴边位移会让其溢出 280 窗口被裁）。`dockEdge` 的两个来源：① 挂载时 `getConfig()` 读 `app.overlayDocked`（Rust 持久化，跨重启同时恢复形态与贴齐边）；② `setOverlayPosition` 的返回值（四边 = 已吸附、`null` = 超阈值仅钳制 / 复位），两处都收敛到纯函数 `isOverlayEdge`（脏值一律按「未吸附」处理）。**拖拽一进入 dragging 立即还原常态 36×36 并归零位移**（即时「已拖出」反馈，同时保证松手 persist 量到的是常态胶囊尺寸），persist 返回值再定夺是否重新收缩 + 贴齐；双击复位返回 `null` → 还原常态、无残留位移。形态过渡走 `transition-[…,translate,…,width,height]` + `duration-300 ease-[cubic-bezier(0.23,1,0.32,1)]`：v4 的位移是**独立 `translate` 属性**（非 `transform`，不显式列入 transition 就瞬跳），`h-9 w-9` → `h-8 w-8` 是显式 px 可直接插值。四边可见性推演（轴向 / 符号 / 16px / 图标 6px 余量 / 不越窗口矩形）由 `overlayDrag.test.ts` 的 `docked compact capsule flush placement` 组锁定。**只改胶囊自身 DOM 与 transform、窗口常驻 280×64 不变、不产生任何 `set_overlay_size` 类调用**，Rust 落点契约（0.5.4 半隐中线）**零改动**，与手势/会话期几何不变量无冲突（形态与位移切换全部发生在手势结束 persist 之后，或 dragging 判定后的纯视觉还原）。
- **双击复位保留**：第 1 击 latch 启动会话；第 2 击（`DOUBLE_CLICK_MAX_MS` 内、距上次轻点位移 ≤ `TAP_DISTANCE_PX`）走 `cancel-session`（静默，不出空录音报错），随后 `dblclick` 调用 `onDoubleClick` → `setOverlayPosition(null, null)`，Rust 恢复底部居中默认位——正好是「点错了撤销」。`lastTap` 在每次轻点 `pointerup` 记录并**跨下一次 `pointerdown` 保留**；dblclick 的门禁**不用 status**（第 2 击时 overlay 可能仍是 `recording`），而以 `onDoubleClick` 对 `lastTap` 的时效检查为准（PTT 按住不会留下新鲜 `lastTap`，故不会被误复位）。
- **latched 会话豁免误杀**：`onPointerCancel` / `onWindowBlur` / `onWatchdog` 的 `cancel-session` 只作用于「指针仍按下」的活跃 `pending` / `holding` / `dragging`；已松手的 latch 会话 phase 恒为 `idle`，上述路径对其早退。故点其他应用、窗口失焦或看门狗都不会误杀 latch 录音。`holding` 期间若指针被系统取消则 `stop-session`（保存音频而非丢弃）。
- **静音自动停止**：仅对 latched（已松手）会话生效——renderer 借 AudioRecorder 持续上报的音频电平（`onAudioLevel`）刷新「最后说话时刻」，静音超 `SILENCE_AUTO_STOP_MS = 5000ms` 自动 `stop-session`；PTT 按住不受影响。判定为 `overlayDrag.ts` 的纯函数 `isSilenceAutoStopDue`。

**录音 / 处理态（0.5.6 起渲染在 `SessionHUD.tsx` / session 窗，见该条目）**：latched 录音期间待机胶囊仍可拖拽移窗（录音继续，大胶囊在下方居中不动）；在 latched 录音期间轻点待机胶囊本体即停止识别（结果展示在 session 窗）。

**视觉描边**：待机胶囊本体已去除 `border border-white/10` 矩形描边，改为极淡的 `ring-1 ring-white/[0.06]` 配合原有阴影，在浅色背景下维持轮廓但不再呈现明显矩形边框。会话胶囊与其状态圆章（ProcessingBadge / SuccessBadge / ErrorBadge）的 ring / border 保留，用于小面积语义区分。

### `Hub.tsx`

`hub` 窗口（`App.tsx` 按 window label 路由）的**选区快捷动作圆环面板**：右键常驻胶囊、或侧键落点「快捷 Hub」（`picker.x1Action`/`x2Action` 取 `hub`）的鼠标侧键弹出的圆环动作面板（翻译 / 润色改写 / 解释说明三扇区，几何见 `lib/hub-geometry.ts`）。侧键唤出以**鼠标为环心**（胶囊关闭也一样可用），胶囊锚点才跟随吸附边 `dockEdge` 画半环，鼠标锚点恒完整圆环（贴边由 `edgeFromRingCenter` 兜底）。**窗体透明**（`html.overlay-html` 撤掉 body 主题底色）：只画半透明圆弧扇区与其上的浮动信息，WebView2 默认右键菜单被抑制，右键 = 收起。状态流由 Rust `hub-update` 驱动（**捕获期隐藏窗口、绝不显示「正在读取选区…」**，有选区直接进 `ready` 展开圆环 + 选区预览；空选区显示 `notice: true` 轻提醒「当前选区没有任何内容」0.3s 后自动藏窗，锚定在环心指针旁；挂载时经 `getHubState` 兜底首包竞态，每次收到载荷经 `requestAnimationFrame` 回传 `hubReady(readySeq)` 供宿主确认绘制完成后立即 `show()`）。仅 `ready` 态扇区可点，hover 动效（放大弹出 + 主色提亮 + 辉光，`index.css` `.hub-sector`）挂 CSS `:hover`。**点击任一动作（翻译选完目标语言、润色改写、解释说明）后，Hub 圆环立即自动关闭**，不再以半透明圆环挂在屏幕上等待模型返回；后台 LLM 交互与结果展示交由独立的 `ResultPopup.tsx`（`result` 窗口）承接。收起路径：动作点击立即自动关闭、点扇区外任意处 / 右键（语言选择器弹出时先收选择器）、以及 Windows `mouse.rs` 全局钩子的点外点击收起（仅作用于 hub 圆环，绝不影响 `result` 结果浮窗）。

### `ResultPopup.tsx`

`result` 窗口（`App.tsx` 按 window label 路由）的**独立选区结果浮窗**：承接 Hub 后台执行的翻译 / 润色改写 / 解释说明结果（`result-update` 事件 + 挂载时 `getResultState` 兜底防首包竞态，载荷清洗与代际合并逻辑在 `lib/result-popup-state.ts`）。**核心行为**：① **失焦绝不自动关闭**、点击外部绝不自动关闭、点击正文空白绝不自动关闭，始终由用户通过顶栏右上角 `×`、底栏「关闭」按钮、或本窗持焦时按 `Esc` 主动关闭，绝不丢失过程数据；② 本窗可聚焦（`focusable: true`，Rust `harden_result_window` 去 Win11 蓝框、去原生标题栏、清 DWM 背板、关浏览器快捷键但保留 `Ctrl+C`/`Ctrl+A`），支持鼠标划选正文按 `Ctrl+C` 复制与滚轮滚动；③ 顶栏支持按住拖动移动窗口位置（拖完通知 `markResultUserMoved`，后续结果沿用用户放的位置）；④ 保留原文摘要条（超长可折叠/限高滚动）；⑤ 后台交互期间以 `248×54` 主题色紧凑小胶囊展示于屏幕下方正中（醒目清晰、不抢焦点、可点 `×` 取消），结果返回后展开为 `440×340` 结果卡片，同时在已有结果期间发起新任务保留旧结果元数据并支持单独取消后台任务；⑥ 「复制」优先走真实 HWND + 读回校验的后端 `copyText`（失败回退 `navigator.clipboard` 并内联提示，成功亮绿「已复制」）；「插入 / 替换」（翻译与润色提供，解释不提供）先保底写入系统剪贴板再还焦原应用注入，不可编辑选区也绝不丢数据、不自动关窗。

### `Picker.tsx`

`picker` 窗口（`App.tsx` 按 window label 路由）的**快速插入面板**：鼠标侧键 X1/X2 单击弹出（再按一次收起，`mouse.rs` 钩子 toggle），点选/键盘速选注入到当前光标。**顶部页签切换「剪贴板 / 常用词」**（默认剪贴板页签、常用词页签在右；段控滑块 + 条目数角标），单页签独占列表区——常用词再多也不会把剪贴板顶出可视区。常用词（按 localStorage 使用计数 `voicekey.picker.usage` 排序）/ 最近剪贴板（最新在前，相对时间标签在**条目底部自成一行**——挂条目右侧太挤正文宽度；**长条目自动折叠**——单个文本条目折叠态最高固定 `3.5cm`（正文区 `6rem` + 底部渐隐遮罩），超出时自动折叠仅展示前半部分并在底栏右侧显示小巧的「展开 / 收起」按钮（展开后正文过长时右上角同步提供辅助收起入口，防止底部按钮滚出可视区），点击条目主体无论折叠/展开态均照常插入，展开后未插入也未收起时滚动鼠标滚轮自动折叠，重开面板 / 切页签 / 键盘导航 / 搜索变更 / 固定删除时自动复位；**图片条目以缩略图呈现**——`thumb` data URL 撑缩略框、缺文件显「图片」占位，点选走 `pickerInsertImage` 写回剪贴板 + 粘贴，且不出「固定」按钮——图片变不了文本常用词；**图文双载荷条目**（`kind: "both"`，Excel / WPS 复制单元格）缩略图是**主体外**的独立按钮（嵌套 button 非法）——点缩略图 `pickerInsertImage` 以图片插入、点正文 `pickerInsert` 以文本插入（回车 = 文本、Shift+Enter = 图片），「固定」可用（固定的是正文，移除按条目键 = 图片名））；←/→ 切换页签、方向键 + Enter 速选、Delete 删除选中项、Esc 收起（点外 / 侧键收起走钩子）。**自建搜索**：页签栏右侧搜索按钮或 Ctrl+F 展开搜索行（自动聚焦、开时全选旧词），按文本大小写不敏感过滤当前页签（图片条目以「图片」标签参与匹配），搜索框内 ↑/↓/Enter 仍驱动列表、←/→/Delete/Home/End 让位文本编辑，Esc 先清词再收搜索行、面板外 Esc 照旧收面板；面板重开（新 `open_gen`）自动清词。WebView 自带查找栏等**浏览器级快捷键**（Ctrl+F/P/R、F5、F12、缩放）在 Windows 侧由 `windowing::disable_webview_browser_shortcuts` 关闭，页面层 `isBrowserShortcut` 再兜一道（编辑键 Ctrl+X/C/V/A/Z 不受影响）。**面板宽度可自定义**：窗口右缘拖拽把手（窗缘空白带内，点击不冒泡收起）拖动调宽（`setPickerWidth`，拖动中不落盘、松手持久化到 `picker.panelWidth`），下次打开按记忆宽度弹出。**条目动作按钮（0.11，0.12 起纵向排列）**：剪贴板条目尾部上下叠放的「固定」（`pinClipboardEntry`，**移动**进常用词——Rust 侧先落 `userSnippets` 再从剪贴板历史移除，失败不丢数据；256 字符 / 100 条上限前端预检给本地化提示）与「删除」（`deleteClipboardEntry`，按条目键唯一定位：文本 = 正文、图片 = 文件名）；常用词条目尾部「取消固定」（`removeUserSnippet`，不回填剪贴板）。行是「主体区域 + 尾部动作列 + 底栏」结构（整行主体含底栏空白区均可点击插入，仅缩略图/展开收起/固定/删除按钮阻止冒泡）；尾部动作列仅在鼠标悬停本行或键盘导航选中本行时淡入并可点击，未显示时置 `pointer-events-none` 防止拦截点击。落点（X1 → 常用词页签 / X2 → 剪贴板页签 / `both` = 默认剪贴板页签）决定初始页签（目标页签为空且另一页签有货时退过去）。**动效**：打开走「窗口隐藏时先推新数据 → `picker-ready` 握手完成 `show()` → 卡片 `160ms` 柔和上浮淡入（`opacity 0→1` + `translateY(4px→0)`，去掉 `scale` 缩放跳动）」链路，避免旧版先亮旧画面再塌缩重排导致闪烁；收起时由宿主发 `picker-closing(gen)` 从当前瞬时不透明度平滑淡出 `110ms` 后再隐藏窗口，期间已切鼠标穿透且仅当焦点仍在面板自身时立即还焦给先前应用；页签切换才播方向滑入 + 条目错峰（`data-anim` 门禁，打开定落点走瞬切；列表走 `.picker-scroll` 极细 4px 圆角滑块 + `scrollbar-gutter: stable`，剪贴板与常用词切换 0 宽度跳变且与顶部页签栏左右齐平）；动作按钮 hover / 选中时淡入（常显太抢正文）；`prefers-reduced-motion` 一律降级为纯透明度过渡。数据流：Rust `picker-update` 推送（仅首包等待超时或重建时才延迟补发一次，正常热窗口握手就绪不再多发）+ 挂载 `getPickerData` 拉取兜底（丢弃落后于 `latestGenRef` 的迟到载荷，防回退 `openGen` 打断入场动画）；**同代更新保留选中态**：`applyPayload` 仅在新 `gen` 到达时重置选中态、页签、搜索与展开态，同代刷新（过期 / 固定 / 删除 / 兜底）经 `picker-selection.ts` 的稳定内容寻址 key 跟随或就近夹取，且仅在键盘导航（`↑/↓/Home/End`）时触发 `scrollIntoView`；点选 → `pickerInsert` / `pickerInsertImage`（前后端双层单飞防重入，防双击/连按 Enter 重复粘贴；Rust 先还焦点给先前应用——双线程 `AttachThreadInput` + `BringWindowToTop` + `SetForegroundWindow` 并轮询确认生效，未切回目标窗口时保持打开可重试，再走 `inject_text_with_mode`），插入后收起。窗体透明（`overlay-html`），面板本体是圆角卡片、配色随主题（`popover` 系 token；主题切换经 `useTheme` 的 storage 跨窗口同步跟上）。

### `SessionHUD.tsx`

`session` 窗口（`App.tsx` 按 window label 路由）的**会话态胶囊**：0.5.6 与 overlay 待机胶囊解耦，固定渲染在屏幕下方居中的独立透明窗口里。承载录音（268×52 深色玻璃胶囊：琥珀麦克风呼吸圆章 + 无流式文本时的迷你波形 / 流式文本单行截断 + 尾部弱化 + 流光光标）、处理（阶段色转圈圆章：转写 / 精修 / 翻译）、成功（绿勾 + 转写预览）、错误（红叉 + 错误文案）与取消按钮。**胶囊皮肤（设计 4.2）**：`useCapsuleSkin` 为 `pet` 时 `Pet` 叶精灵顶替状态圆章（≤40×40 防挤压文字），单行文字 / 波形 / 取消钮不动；`audio-level` 电平写入 `--pet-level` 驱动张嘴。视觉 / 交互与拆分前 overlay 会话态胶囊基本一致，并补了内容层动效：session 窗 show 时大胶囊从 `opacity-0 scale-[0.93] translate-y-1.5` 淡入 / 微升（200ms、约 75ms 延迟起步，幅度被 280×64 窗口余量钳制），`recording` / `processing` / `success` / `error` 状态圆章切换时统一套用 `hud-pop` 弹性出现，与成功 / 错误态原有动画保持家族一致。

窗口生命周期权威在 Rust：`commands::session_show` 在每次会话启动时（键盘 PTT / 鼠标中键 / hold / latch 皆经 `start_session_internal`）把本窗定位到**光标所在监视器工作区底部居中**并显示（与 overlay 显隐、拖拽位置完全无关）；回到 idle（成功 / 错误 / 降级提示展示超时，取消、误触静默）由 `commands::overlay_emit_idle` 唯一收口隐藏——**展示时长按态区分**（`commands.rs` 常量）：普通成功 1.2s、带降级提示的成功 3s、错误 6s（PTT 场景用户正对着别的应用，胶囊常是唯一反馈面，1.2s 一闪即逝读不完）。**降级轻提示（0.19）**：成功闪现载荷可带 `note`（`refine-failed` / `translate-failed` / `inject-failed`），琥珀色文案顶替转写正文（全文挂 `title`）——润色 / 翻译 / 注入静默回退时用户不再误判「功能坏了」。**错误文案两行显示**（`line-clamp-2`，52px 胶囊内放得下）而非单行截断。**轻闪（0.19）**：`capsule-nudge` 事件只重播徽章 `hud-pop`（key 含 nudge 计数），用于「处理中再按 PTT」的「听见了但没动」反馈。翻译快捷键的成败反馈也点亮本窗（`translate.rs::emit_overlay` → `session_show_for_feedback`），会话进行中自动跳过（不重锚定）。事件与 overlay 同源：`app.emit` 广播的 `overlay-update` / `audio-level` 各窗各听。本组件**只渲染、不开关窗口**：收到 `idle` 渲染 `null`（隐藏前最后一帧透明无闪烁）。托盘「显示 / 隐藏悬浮胶囊」只作用于 overlay，绝不隐藏本窗；hold 手势在途时两窗同显（手指下待机胶囊不动，大胶囊下方居中）。

**顶部细条关闭问题排查**：HUD.tsx 中没有任何关闭 / 隐藏 overlay 窗口的前端调用；可能触发会话结束的路径（`handleHoldEnd`、`handleCancel`）均不会隐藏窗口。原胶囊顶部的「细条」最可能是 CSS `border-white/10` 与透明窗口 / DWM 边框共同造成的视觉工件；移除胶囊边框后该视觉条应消失。若移除后点击胶囊顶部仍会关闭悬浮窗，则根因在 Rust / DWM 侧（`windowing.rs` 的 `suppress_focus_frame` 或窗口阴影处理），需由 Rust 侧继续排查。

点击不抢焦点依赖 Rust 侧 `WS_EX_NOACTIVATE` 硬化（见 `src-tauri/README.md`）。

**hover 穿透（0.5.15，与 HUD 同机制）**：本窗同为 280×64 透明窗，根容器 `pointer-events-none`，胶囊（268×52 居中）可见矩形经 `setOverlayHitRect` 推给 Rust——矩形外的点击 / 滚轮穿透到下层应用；`idle` 渲染 `null` 时推 `null`（恒穿透）。录音 / 处理中 `setOverlayHoverGrab(true)` 锁定交互（取消按钮必须 100% 可点，不赌 hover 翻转时序），成功 / 错误展示无按钮、交给 hover 判定。

### `Pet.tsx`

胶囊宠物「叶精灵」（设计 4.2）：内联 SVG + CSS 类切换的共享形象组件，零图片素材，待机窗与会话窗共用避免两套漂移。五态映射 `OverlayStatus`（idle 呼吸眨眼 / recording 眼睛睁大、张嘴幅度由 CSS 变量 `--pet-level` 跟电平 / processing 摇摆 + 思考点 / success 雀跃 / error 耷拉轻抖），processing 三档（transcribing / refining / translating）只由胶囊文案区分。动画只用 transform / opacity（常驻悬浮窗不触发重排），`prefers-reduced-motion` 降级为静态形象（`index.css` 的 pet-\* keyframes）。皮肤由 `lib/useCapsuleSkin.ts` 决定（默认经典款零变化）。

### `SessionNotifications.tsx`

主窗口录音反馈监听组件（渲染 `null`）：订阅主进程 `error` / `hint` / `transcription` / `session-status` 事件并用 sonner toast 呈现——错误（`toast.error`）与转写结果必报，`hint`（如「请在其他应用中按住说话」、热键回退）走中性 toast 不渲染成故障，`recording`/`processing` 等瞬态状态跳过以免刷屏；仅在 main 窗口挂载（overlay/background 窗口不响应）。

### `HotkeyRecorder.tsx`

快捷键录制组件，用于设置页录制和校验快捷键。录制开始/结束（提交、Esc、点击外部、失焦、卸载）时通过 `setHotkeyCaptureActive` 切换 Rust 端录制态守卫，防止录入组合键时误触发全局录音/翻译；AltGr 松开时的合成 Control keyup 被忽略，裸右修饰键提交集合内的 `*Right` token。

### `Waveform.tsx`

根据实时音频电平渲染波形动画（session 窗录音胶囊 `SessionHUD` 使用）：每根柱子采样略有延迟的历史电平形成行波，配合钟形包络与缓动跟随，静止时有轻微呼吸感。

### `VoiceWave.tsx`

品牌装饰声波：一排高度各异的竖条，`active` 时上下脉动，颜色继承 `currentColor`。纯装饰，不读取真实音频，用于侧栏待命卡、主页英雄区与历史记录。

### `HotkeyKeys.tsx`

将 Electron Accelerator 字符串渲染成一组实体键帽（按平台映射 ⌘ ⌥ ⇧ ⌃ 等符号）。

### `HotkeySettings.tsx`

快捷键配置卡片：录音、打开设置与翻译快捷键统一使用录制控件，含校验与重置；录音快捷键支持单修饰键。

### `AccentSelector.tsx`

强调色选择器：以色块 + 名称展示「跟随主题」与 6 种显式强调色，支持键盘导航与 `aria-checked` 选中态。「跟随主题」不写 `data-accent`，主色随界面主题走；显式色覆盖主题主色系。

### `SegmentDisplay.tsx`

七段数码管显示：暗底 LED 模块（`.vk-seg-plate`）+ 分段数字 SVG，点亮段继承 `--primary` 并带辉光，未点亮段保留幽灵段。支持 `0-9`、小数点、冒号与 `- _ =`；段位映射在 `lib/segment-display.ts`。侧栏底部版本号使用。

### `ChangelogDialog.tsx`

更新日志对话框：构建期嵌入仓库根 `CHANGELOG.md?raw`，按版本分节展示，仅渲染 `>= 0.5.0` 的版本；正文使用 `renderMarkdown` 渲染为 HTML，配套 `.vk-changelog-md` 作用域样式覆盖标题、列表、行内 code、代码块、链接、分隔线等；外链优先经 `window.electronAPI.openExternal` 打开，无桥方法时降级为 `_blank` 新标签页。

### `LogViewerDialog.tsx`

日志查看对话框，负责展示主进程日志尾部内容。

### `StatsOverview.tsx`

主页累计数据条（识别字符总数 / 录音总时长 / 活跃天数 / 峰值日 / 当前连续 / 最长连续 / **语速（字/分）/ 平均每次（字数 + 时长）/ 最活跃星期（工作日占比）**，设计 4.1 起六格、派生指标扩到九格）：单面板 `gap-px` 发丝线分隔，与首页仪表台风格一致。接收 `HomePage` 合并后的 `DictationStats`（累计字段来自 Rust 独立统计存储 `get_stats`，历史删除不清零；语速 = 字符 ÷ 音频时长，无时长显示 —；星期分布按 ISO 周一 = 0，本地化短星期名）。

### `ToolUsagePanel.tsx`

主页「AI 工具箱与 Hub 用量」面板：顶部三格汇总工具总调用、快捷 Hub 调用与 Hub Token 消耗（含本地估算轻提示与全部 LLM Token 合计），下方三列独立卡片展示翻译 / 润色改写 / 解释说明各自的累计次数、Token 消耗、占比进度条、Hub 次数与近 7 天增量，空态下给出简洁使用引导。

### `ActivityCalendar.tsx`

GitHub 式活跃日历（近 53 周 × 周一..周日热力网格）：支持「识别字数 / 工具次数」双维度切换；听写维度取 `computeStats.dailyCharacters`，工具维度取 `actions.daily` 中每日翻译/润色/解释说明调用次数与 Token 消耗，均来自持久化统计、删史不缩水；色阶与 `HourHeatmap` 同口径（相对峰值五档），悬停 `title` 显示对应日期指标，图例「少 → 多」。

### `HourHeatmap.tsx`

按小时活跃度热力图（设计 4.1）：支持「听写字数 / 工具次数」双维度切换，24 格纯 div 网格（无 recharts），底色五档色阶按当前维度强度，标注最活跃时段与峰值；听写读 `DictationStats['hourly']`（本地小时 0..23），工具读 `actions.hourlyCalls`。

### `BadgeGrid.tsx`

成就徽章网格（14 枚听写成就 + 6 枚 AI 工具箱/Hub 成就共 20 枚）：`lib/stats.ts::ALL_BADGE_IDS` 全集两态（已点亮 / 未点亮），由 `computeBadges` 纯推导（听写：累计字数 / 单日峰值 / 连续天数 / 累计音频 / 峰值小时时段；工具箱：初次翻译 / 初次润色 / 初次解惑 / 全能工具箱 / 效率达人 / Hub 万词引擎），头部显示解锁进度，每项附简短解锁条件提示与悬停 `title`。

### `InteractiveCharts.tsx`

首页使用趋势图组件，支持「工具次数 / Token 消耗 / 识别字数」三种指标视图与 7/30/90 天范围切换：工具次数采用多系列堆叠柱状图（翻译 / 润色 / 解释说明，图例可点击显隐，单柱与堆叠柱自动圆角收口），Token 消耗与识别字数采用多系列/单系列平滑面积图（7 天视图显示数据圆点），附周期汇总条与空态引导；数据优先读持久化每日合并统计 `actions.daily`，删史不缩水。

### `BrandMark.tsx`

芷若 (Zhiruo) 品牌标记：兰草叶片 + 声波弧的单色 SVG（`currentColor` 着色），与 `src-tauri/icons-src/icon.svg` 主图标造型一致。被 `TitleBar` 品牌区使用；改造型时标题栏同步生效。

### `TitleBar.tsx`

自定义窗口标题栏组件，提供：

- 品牌区（小 Logo + 应用名）
- 可拖拽区域（`data-tauri-drag-region`；主窗口固定尺寸，双击不做任何事）
- 最小化 / 关闭按钮（**无最大化**——主窗固定 1100×720、不可缩放/最大化，布局按该视口定稿）
- macOS 兼容（左侧留出交通灯空间，控制按钮保持右侧与 Windows 一致）
