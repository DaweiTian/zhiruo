# pages/

## Microphone Selection

`SettingsPage.tsx` detects available audio-input devices in the renderer, lets
the user persist a selected microphone, and keeps the system default as the
unchanged fallback. If Chromium or the OS replaces a saved device ID,
Settings automatically rebinds it only when exactly one currently available
device has the same exposed label; ambiguous duplicate labels still require an
explicit user choice.

路由页面组件目录。

## 文件

- `HomePage.tsx` - 首页仪表台：页头（问候）→ 语音控制台（待命胶囊 + PTT 键帽 + 品牌声波）→ 今日带（英雄数字「今日字数」+ 2×2 四项：今日录音与精确时长 / 今日工具调用与译润解明细 / 今日 Token 与 Hub 消耗 / 近 7 天周环比）→ 「AI 工具箱与 Hub」用量面板（`ToolUsagePanel`：工具总调用 / Hub 调用 / Hub Token 消耗 + 翻译·润色·解释三卡片）→ 累计数据条（`StatsOverview`）→ 听写与工具活跃战绩（双维度 `ActivityCalendar` + 双维度 `HourHeatmap` + 20 枚 `BadgeGrid` 成就徽章）→ 三视图趋势图（`InteractiveCharts`：工具次数 / Token 消耗 / 识别字数）。监听 `transcription` / `history-updated` / `action-history-updated` / `stats-updated` / `config-updated` 防抖合并刷新。趋势图 `InteractiveCharts`（recharts）为 `React.lazy` + `Suspense`。
- `SettingsPage.tsx` - 设置页：顶部提供**吸顶标题导航与实时搜索定位**（`sticky top-0` 常驻搜索框 + 分区胶囊导航条，支持 `Ctrl+F` 聚焦、`Esc` 清空、ScrollSpy 滚动自动高亮当前分区、滚轮横向滑动导航、多关键词检索过滤与下拉快速跳转，点击分区标题或搜索结果项平滑滚动并短暂高亮目标卡片/具体设置控件；纯函数索引与高亮切分在 `lib/settings-search.ts`）。语言切换即时生效（`set_config` 检测到 `app.language` 变化即广播 `app-language-changed`，各窗重译 + 托盘菜单换语），其余设置防抖自动保存；管理云端识别（方言/模型）、麦克风、快捷键、开机自启、Linux/Omarchy 集成，以及 DeepSeek 排在首位的共用 LLM 连接（语音润色、语音/快捷键翻译与快捷 Hub 翻译/润色/解释说明共用）和润色、语音输入翻译、选中文本翻译快捷键三个独立开关。**右栏（自动保存状态 / 连接体检 / 版本·检查更新）走 `lg` 断点**（0.19：主窗固定 1100px，原 `xl` 永不命中、整条右栏不可见，保存失败因此完全静默）。启用任一功能时校验连接；目标语言随时可设置。另有「文本注入」卡片（设计 2.2：`inject.mode` 四选一 `auto | paste | type | clipboard`，auto 逐级回退并在只落剪贴板 / 失败时经 `inject-fallback` 让 HUD 软提示；设计 2.3：`inject.streamTyping` 流式打字机开关——纯转写时 ASR 增量逐段打进焦点，润色 / 翻译开着自动退回整段注入）。润色节含「输出风格」Select（设计 3.1：默认/正式邮件/小红书/周报/极简/商务书面语/自定义，自定义展开 Textarea）；识别节含「识别语种」Select（`asr.language`：自动检测 / 中文 / 英文，明确语种可提升准确率）与「自定义热词表」Textarea（设计 3.2：每行一词，draft 态 + 换行拆合，帮助文案写明多通道局限）。外观节含「胶囊形象」二选一（设计 4.2：经典 / 叶精灵，`useCapsuleSkin` localStorage，卡片内嵌实时预览）。Windows 下另显示「鼠标触发」卡片（中键按住说话开关，随防抖自动保存经 `set_config` 即时安装/卸载钩子）与「快速插入面板」卡片（侧键 X1/X2 开关与落点——落点含「快捷 Hub」选项（`hub`，以鼠标为中心展开选区面板，不受速插开关影响），剪贴板采集开关/上限/一键清空、常用词 Textarea 草稿、从历史学到的候选点击确认入库；非 Windows 全部隐藏）。**API Key 脱敏**：填写/粘贴阶段明文可核对，自动保存确认后值变为占位符并以密码点显示，且**不提供任何查看入口**（无眼睛按钮、无 `getConfigSecret`）。
- `settings-config.ts` - 设置页配置归一化、润色连接字段完整性判断、连接变更后的润色功能开关 reconcile（完整保留/恢复、不完整快照后关闭）、按连接指纹（provider/端点/模型/密钥）短时缓存连接检测结果（TTL 内切回不再重复实测）与保存后密钥遮罩同步（覆盖 LLM 各 provider 与 MiMo ASR 密钥）；仅替换本次已保存且未再次编辑的密钥，避免 IPC 往返覆盖并发输入。另含 `applyPersistedHotkeyState`：`set_config` 回滚快捷键（`hotkeyRolledBack`）时用持久化值覆盖渲染层 hotkey 状态并清除 dirty，防止非法值随每次自动保存反复重发、反复弹错；`normalizeRendererConfig` 同时补全 `mouse.middleClickPtt`、`picker`（`normalizePickerConfig`：落点字面量 `snippets|clipboard|both|hub`（非法退回默认）、条数上限夹取 5–100、面板宽度夹取 240–720（默认 320）、常用词清洗与 userGlossary 同纪律、单条 256 字符）、`inject`（`normalizeInjectConfig`：模式字面量 `auto|paste|type|clipboard`，非法退回 `auto`）等新字段默认值。
- `settings-config.test.ts` - 设置页原有 ASR 模式选择兼容、润色连接完整性、Provider 切换功能开关 reconcile、连接指纹稳定性/失效与检测缓存 TTL、保存后密钥遮罩与并发编辑保留、MiMo 连接解析/归一化与 ASR 密钥遮罩回归测试。
- `HistoryPage.tsx` - 语音识别历史页（`/history`）：搜索、排序、按天分组与虚拟滚动（设计 3.3：扁平行模型 `[groupHeader, ...rows]` 交给 `lib/useVirtualList` 手写窗口化，只渲染视口 ± overscan 行），支持复制（含按钮已复制微反馈）、删除与清空；实时读取 `history.retentionDays` 配置展示保留天数（或「永久保留」，点击可跳往设置页）并响应配置变更；接入 `lib/history-cache.ts` 内存缓存与稳定双列骨架屏，切换历史标签时首帧命中缓存或保持完整页头骨架，避免整页退回「加载中...」造成闪落；首次加载后静默预热其余历史类别；破坏性操作统一走样式化 Dialog 确认，行可键盘激活（`role="button"` + tabIndex + Enter/Space）。
- `ActionHistoryPage.tsx` - AI 动作历史页（按 `kind: 'translate' | 'polish' | 'explain'` 复用，分别对应 `/history/translate`、`/history/polish`、`/history/explain`）：展示原文与结果（译文 / 润色结果 / Markdown 解释说明，翻译含目标语言徽章，带 Hub 来源与 Token 消耗时展示轻标签），支持同时搜索原文与结果、按天分组与虚拟滚动、复制结果/复制原文（含按钮已复制微反馈）、单条删除与按类别独立清空（清空某类不影响其余类别），同样实时跟随 `history.retentionDays` 与 `action-history-updated` 事件刷新；按 `kind` 切换时在同一次 render 内同步读取 `lib/history-cache.ts` 对应缓存、带类别前缀隔离虚拟行测量 key、`useLayoutEffect` 归零滚动位置，且无缓存时保持完整页头与稳定骨架屏，消除侧边栏切换闪落。
