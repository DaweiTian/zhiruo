//! 快速插入面板（鼠标侧键 X1/X2 唤出，label `picker`）。
//!
//! 形态（产品定稿，见《docs/功能方案设计.md》批次一）：
//!
//! * **手势**：X1/X2 全接管，单击即开（`mouse.rs` 吞事件后 enqueue 到
//!   [`toggle`]）；面板打开时再按一次侧键 = 收起（开关语义，不叠层）。
//! * **面板**：新窗口贴鼠标指针弹出（约 320×380），整只钳进锚点所在屏幕
//!   的工作区（复用 [`OverlayFrame`] 的夹取）；顶部页签切换「剪贴板 /
//!   常用词」（默认剪贴板页签）——单页签独占列表区，常用词再多也不会把
//!   剪贴板顶出可视区；←/→ 切页签，方向键 + Enter 键盘速选，Esc / 点外 /
//!   再按侧键收起。
//! * **落点**：X1 默认「常用词」页签、X2 默认「剪贴板」页签；`picker.x1Action`
//!   / `picker.x2Action` 可改成 `snippets | clipboard | both | hub`
//!   （`both` = 默认剪贴板页签；`hub` 不开本面板，`mouse.rs` 路由到选区
//!   快捷 hub）。
//! * **注入**：点选条目走 `inject::inject_text_with_mode`（按 `inject.mode`
//!   分派，设计 2.2 兼容回退）；图片条目走 `commands::picker_insert_image`
//!   → `inject::paste_image`（图片只能剪贴板粘贴）。插入前把前台窗口还给
//!   先前应用（[`restore_foreground_if`]，代际守卫）——面板是可聚焦窗口
//!   （键盘导航需要），不还焦点的话 Ctrl/V 会打进面板自己。
//! * **常用词**：手动管理在 `picker.userSnippets`（设置页编辑；0.11 面板
//!   条目按钮可固定 / 删除——固定 = 从剪贴板历史**移动**进来，见
//!   `commands::pin_clipboard_entry`）；从历史学的候选（[`ngram_candidates`]）
//!   只进候选列表，人工确认才入库。
//!
//! 窗口生命周期照 `hub.rs` 的按需重建 + 点外收起模式（`windowing.rs`）。

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use tauri::{AppHandle, Manager, Runtime};

/// 面板窗口的默认逻辑尺寸（与 `tauri.conf.json` 的 `picker` 条目一致）。
/// 宽度可被用户拖右缘把手调整（`picker.panelWidth`，[`resize_picker_width`]），
/// 打开时一律按持久化宽度落位——高度固定。
pub const PICKER_WINDOW_W: f64 = 320.0;
pub const PICKER_WINDOW_H: f64 = 380.0;

/// 面板是否开着（`mouse.rs` 点外收起钩子据此门禁；只读原子量）。
/// 打开序列**开始**时就置位（`show` 之前）：建窗 / 定位期间的点外点击也要
/// 能走到收起路径，不留「开着但点不掉」的窗口。
static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

/// 面板会话状态。一把小锁罩住「开/关 + 代际 + 前台快照 + 落点」的组合变更，
/// 锁内只动字段——不碰窗口 / 磁盘 / Win32（无锁序风险）。
///
/// **代际**（`open_gen`，0 = 关闭）让跨线程收尾只作用于自己那一代：
/// `picker_insert` 的插入后收起、打开序列尾部的竞态复查都带代际，用户在
/// 插入延迟期间「点外收起 → 侧键重开」时，陈旧的收尾不会把刚重开的面板
/// 藏掉，前台快照也不会串到新一代头上（否则 Ctrl/V 会打进面板自己）。
struct PickerSession {
    open_gen: u64,
    /// 打开面板前的前台窗口（`hwnd`，Windows）；插入前还焦点用。0 = 未知。
    prev_foreground: isize,
    /// 最近一次打开的落点（`get_picker_data` 兜底：`picker-update` 可能
    /// 先于渲染层监听器到达——面板首开时 React 还没挂载）。
    focus: PickerFocus,
}

static SESSION: Mutex<PickerSession> = Mutex::new(PickerSession {
    open_gen: 0,
    prev_foreground: 0,
    focus: PickerFocus::Both,
});

/// 代际发号器（0 保留给「关闭」，从 1 起）。
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

/// 面板落点区（X1/X2 的 `snippets | clipboard | both`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerFocus {
    Snippets,
    Clipboard,
    Both,
}

impl PickerFocus {
    fn as_str(self) -> &'static str {
        match self {
            PickerFocus::Snippets => "snippets",
            PickerFocus::Clipboard => "clipboard",
            PickerFocus::Both => "both",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "clipboard" => PickerFocus::Clipboard,
            "both" => PickerFocus::Both,
            _ => PickerFocus::Snippets,
        }
    }
}

pub(crate) fn is_open() -> bool {
    PICKER_OPEN.load(Ordering::SeqCst)
}

/// 侧键单击入口（`mouse.rs` 的串行 worker 调用）。开关语义：开着就收起，
/// 关着就贴指针弹出。`button`：1 = X1，2 = X2。
pub fn toggle<R: Runtime>(app: &AppHandle<R>, button: u8, cursor: (i32, i32)) {
    if is_open() {
        close_picker(app);
        return;
    }
    let config = app
        .try_state::<crate::state::AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    if !config.picker.enabled {
        return;
    }
    let action = if button == 1 {
        &config.picker.x1_action
    } else {
        &config.picker.x2_action
    };
    // 落点 `hub` 在 `mouse.rs` 就已路由到选区 hub，到不了这里；防御性返回，
    // 不能让 `parse` 的兜底把 hub 键误开成速插面板。
    if action == "hub" {
        return;
    }
    let mut focus = PickerFocus::parse(action);
    // 剪贴板采集关着时，「剪贴板」落点退到「常用词」（面板不至于打开即空）。
    if focus == PickerFocus::Clipboard && !config.picker.clipboard_enabled {
        focus = PickerFocus::Snippets;
    }
    open_picker(app, focus, cursor);
}

/// 弹出面板：登记会话代际 → 定位（贴指针 + 工作区夹取）→ 显示 → 下发数据。
/// `cursor` 是钩子记录的物理像素坐标。
///
/// 只在 `mouse.rs` 的串行 worker 上调用（toggle 的 FIFO 语义靠它保证）；
/// 重活（WebView 首次建窗）已由启动预热兜底（`lib.rs`），此处只剩轻操作。
pub fn open_picker<R: Runtime>(app: &AppHandle<R>, focus: PickerFocus, cursor: (i32, i32)) {
    let gen = {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen != 0 {
            return;
        }
        session.open_gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
        session.prev_foreground = current_foreground();
        session.focus = focus;
        // 置位在 show 之前：建窗 / 定位期间的点外点击也要能走到收起路径。
        PICKER_OPEN.store(true, Ordering::SeqCst);
        session.open_gen
    };

    let mut window = match crate::windowing::ensure_picker_window(app) {
        Some(window) => window,
        None => {
            log::warn!("picker: picker window unavailable");
            rollback_open(gen);
            crate::events::session_error(app, &json!({ "message": "快速插入面板窗口不可用。" }));
            return;
        }
    };
    // 宽度记忆：每次打开都按持久化的 `picker.panelWidth` 落位（拖拽调宽只
    // 改这一份），保证用户设置的大小一直有效。
    let width = app
        .try_state::<crate::state::AppState>()
        .map(|s| crate::config::clamp_panel_width(s.config.load().picker.panel_width))
        .unwrap_or(PICKER_WINDOW_W);
    let (px, py) = cursor;
    let anchor = (px as f64, py as f64);
    if place_show_picker(app, &window, width, anchor).is_err() {
        // 极小概率竞态：空闲销毁恰好撞上本次打开（show 落在销毁之后）。
        // 重建后整套落位再试一次，仍失败才回滚放弃。
        log::warn!("picker: show failed; rebuilding once and retrying");
        let Some(rebuilt) = crate::windowing::ensure_picker_window(app) else {
            rollback_open(gen);
            return;
        };
        if place_show_picker(app, &rebuilt, width, anchor).is_err() {
            rollback_open(gen);
            return;
        }
        // 重试成功必须换绑新句柄：旧的已销毁，后续 set_focus / 竞态复查
        // hide 拿旧句柄会静默失败（丢键盘导航、留幽灵面板）。
        window = rebuilt;
    }
    // 键盘导航需要输入焦点（hub 是纯点击面板所以 non-focusable，这里相反）。
    let _ = window.set_focus();

    // 竞态复查：建窗 / show 期间被收起（点外 / Esc / 插入收尾）的话把窗口
    // 藏回去，PICKER_OPEN 跟随最新状态——不把「已关」的会话复活成幽灵面板。
    {
        let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen != gen {
            drop(session);
            let _ = window.hide();
            return;
        }
    }

    let payload = picker_payload(focus, gen);
    crate::events::picker_update(app, &payload);
    // 页面可能正在冷启动重载（本路径的 Reload / WebView2 渲染进程空闲回收
    // 后的重建——闲置几分钟按侧键必踩）：首发会被重置中的页面吞掉，面板
    // 表现为「闪一下就空」。延迟补发一次，仅当代际仍匹配（用户已收起 / 已
    // 重开的新会话不追打）。
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        if current_generation() == gen {
            let payload = current_payload(Some(focus));
            crate::events::picker_update(&app2, &payload);
        }
    });
}

/// 落位 + 硬化 + show（open 的公共尾段；销毁竞态重试路径复用同一套动作）。
/// 硬化走 [`crate::windowing::harden_picker_window`]（含 WebView2 浏览器
/// 快捷键关闭），与 `ensure_picker_window` 同一套，不漏关 Ctrl+F。
fn place_show_picker<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    width: f64,
    anchor: (f64, f64),
) -> tauri::Result<()> {
    let _ = window.set_size(tauri::LogicalSize::new(width, PICKER_WINDOW_H));
    place_picker_window(app, window, anchor);
    crate::windowing::harden_picker_window(window);
    window.show()
}

/// 打开序列中途失败的回滚：仅当仍是本代时清会话（不误伤后来者）。
fn rollback_open(gen: u64) {
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen == gen {
        session.open_gen = 0;
        session.prev_foreground = 0;
        PICKER_OPEN.store(false, Ordering::SeqCst);
    }
}

/// 收起面板：隐藏窗口、清会话。幂等，任意路径可调（Esc / 点外 / CloseRequested）。
pub fn close_picker<R: Runtime>(app: &AppHandle<R>) {
    close_generation(app, None);
}

/// 代际条件收起：`want = Some(gen)` 只收那一代（`picker_insert` 的插入收尾），
/// `None` 无条件收。收不动时（会话已关 / 已换代）什么都不做。
pub(crate) fn close_generation<R: Runtime>(app: &AppHandle<R>, want: Option<u64>) {
    {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen == 0 {
            return;
        }
        if let Some(g) = want {
            if session.open_gen != g {
                return;
            }
        }
        session.open_gen = 0;
        session.prev_foreground = 0;
        session.focus = PickerFocus::Both;
        PICKER_OPEN.store(false, Ordering::SeqCst);
    }
    if let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) {
        if window.is_visible().unwrap_or(false) {
            if let Err(e) = window.hide() {
                log::warn!("picker: hide failed: {e}");
            }
        }
    }
}

/// 当前会话代际（0 = 关闭）。`picker_insert` 开场快照，收尾时条件收起用。
pub(crate) fn current_generation() -> u64 {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner).open_gen
}

/// 面板数据：落点 + 打开代际 + 常用词 + 最近剪贴板（最新在前）。命令边界/
/// 事件载荷，渲染层拿到的永远是形状正确的 JSON。`gen`（`open_gen`）让
/// 渲染层区分「面板重新弹出」（重播入场动画）与「同代内数据更新」
/// （删除 / 固定后的刷新，不重播）。
fn picker_payload(focus: PickerFocus, gen: u64) -> Value {
    let config = crate::config::ConfigStore::new().load();
    let snippets: Vec<&str> = config
        .picker
        .user_snippets
        .iter()
        .map(|s| s.as_str())
        .collect();
    let clipboard: Vec<Value> = crate::clipboard::get_entries()
        .into_iter()
        .map(|entry| {
            let name = entry.image.clone().unwrap_or_default();
            if entry.is_image() {
                let mut item = json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "image",
                    "image": name,
                    "width": entry.width,
                    "height": entry.height,
                });
                if let Some(thumb) = crate::clipboard::image_thumb_data_url(&name) {
                    item["thumb"] = json!(thumb);
                }
                item
            } else if entry.has_image() {
                // 图文双载荷（Excel / WPS 复制单元格）：正文插文本、缩略图插图片。
                let mut item = json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "both",
                    "image": name,
                    "width": entry.width,
                    "height": entry.height,
                });
                if let Some(thumb) = crate::clipboard::image_thumb_data_url(&name) {
                    item["thumb"] = json!(thumb);
                }
                item
            } else {
                json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "text",
                })
            }
        })
        .collect();
    json!({
        "focus": focus.as_str(),
        "gen": gen,
        "snippets": snippets,
        "clipboard": clipboard,
    })
}

/// 供 `commands.rs` 的 `get_picker_data` 使用（面板/设置页按需拉取；
/// `focus = None` 时取当前会话的落点）。文件 I/O 在锁外（picker_payload）。
pub(crate) fn current_payload(focus: Option<PickerFocus>) -> Value {
    let (focus, gen) = {
        let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        (focus.unwrap_or(session.focus), session.open_gen)
    };
    picker_payload(focus, gen)
}

/// 把面板窗口摆到锚点（指针）上：窗口左上角贴锚点，整只钳进锚点所在屏幕
/// 的工作区（[`crate::commands::OverlayFrame`]，与 hub 同一几何兜底）。
fn place_picker_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    anchor: (f64, f64),
) {
    let (cx, cy) = anchor;
    if let Some(frame) = crate::commands::OverlayFrame::resolve(app, window, cx, cy) {
        let (x, y) = frame.clamp_window(cx, cy);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    } else {
        let _ = window.set_position(tauri::PhysicalPosition::new(cx as i32, cy as i32));
    }
}

/// 拖拽调宽（渲染层 `set_picker_width`）：夹取 240–720，再按工作区右缘
/// 限宽（左上角锚定不动，放不下时宁可窄一点也不把窗口顶出屏幕），`set_size`
/// 后用当前位置重跑一次钳制。返回实际生效的逻辑宽度；持久化由命令侧
/// （`persist`）负责。
pub(crate) fn resize_picker_width<R: Runtime>(app: &AppHandle<R>, width: f64) -> f64 {
    let mut applied = crate::config::clamp_panel_width(width);
    let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) else {
        return applied;
    };
    let anchor = window
        .outer_position()
        .map(|pos| (pos.x as f64, pos.y as f64))
        .unwrap_or((0.0, 0.0));
    if let Some(frame) = crate::commands::OverlayFrame::resolve(app, &window, anchor.0, anchor.1) {
        let max_w = frame.max_width_keeping_left(anchor.0);
        if max_w.is_finite() && max_w > 0.0 {
            applied = applied.min(max_w).max(crate::config::PANEL_WIDTH_MIN);
        }
    }
    let _ = window.set_size(tauri::LogicalSize::new(applied, PICKER_WINDOW_H));
    place_picker_window(app, &window, anchor);
    applied
}

#[cfg(windows)]
fn current_foreground() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe { GetForegroundWindow() as isize }
}

#[cfg(not(windows))]
fn current_foreground() -> isize {
    0
}

/// 插入前把焦点还给先前应用——仅当会话仍是 `gen` 那一代（会话已被关掉 /
/// 已换代时焦点已随 hide 归还，或者快照属于新一代，动它会把新会话的
/// 还焦能力偷走）。Windows：先敲 Alt 解锁前台切换限制再 `SetForegroundWindow`。
pub(crate) fn restore_foreground_if(gen: u64) {
    let hwnd = {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen != gen {
            return;
        }
        let value = session.prev_foreground;
        session.prev_foreground = 0;
        value
    };
    restore_foreground_hwnd(hwnd);
}

/// `restore_foreground` 的无窗口句柄版（纯 Win32，测试/命令边界共用）。
#[cfg(windows)]
pub(crate) fn restore_foreground_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    };
    unsafe {
        let target_thread = GetWindowThreadProcessId(hwnd as _, std::ptr::null_mut());
        let our_thread = GetCurrentThreadId();
        // `AttachThreadInput` 把本线程输入队列挂到目标线程上，解锁
        // `SetForegroundWindow` 的前台切换限制（系统只让「收到最后输入的
        // 进程」抢前台，我们吞了侧键事件，不挂队列还焦经常静默失败）——
        // 比敲 Alt 干净：不产生任何按键事件，目标应用收不到 Alt（0.19.7：
        // 金山文档实测会把 Alt 当快捷键前缀吃掉，菜单栏被激活）。
        let attached = target_thread != 0
            && target_thread != our_thread
            && AttachThreadInput(our_thread, target_thread, 1) != 0;
        SetForegroundWindow(hwnd as _);
        if attached {
            AttachThreadInput(our_thread, target_thread, 0);
        }
        // 极少数情况挂队列也换不动前台（目标线程输入队列被独占等）：保底
        // 敲一次 Alt 再试，宁可让前台应用收到一次 Alt 也不能让插入的
        // Ctrl/V 打进面板自己。留痕便于诊断触发频率。
        if GetForegroundWindow() as isize != hwnd {
            log::debug!("picker: AttachThreadInput did not yield foreground; falling back to Alt tap");
            tap_alt();
            SetForegroundWindow(hwnd as _);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn restore_foreground_hwnd(_hwnd: isize) {}

/// 敲一下 Alt（按下+抬起）：`restore_foreground_hwnd` 的**保底**路径，
/// 只在 [`AttachThreadInput`] 挂队列换不动前台时才用。解锁前台切换很可靠，
/// 但 Alt 会被当时的前台应用收到（金山文档会当快捷键前缀激活菜单栏），
/// 所以主路径绝不用它。
#[cfg(windows)]
fn tap_alt() {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    if let Ok(mut enigo) = Enigo::new(&Settings::default()) {
        let _ = enigo.key(Key::Alt, Direction::Click);
    }
}

// ---------------------------------------------------------------------------
// 从历史学常用词候选（n-gram）
// ---------------------------------------------------------------------------

/// 2–6 字片段在历史转写中出现 ≥ `min_count` 次 → 候选（人工确认才入库）。
///
/// 中文分词不可靠，因此只做字符级 n-gram：片段必须含 CJK 字符且全部
/// 字符为字母/数字（挡掉标点夹杂的碎屑）。同一长片段覆盖的子串让位
/// （只留「极大」片段）；被已有常用词**覆盖**的片段（等于或含于其内）
/// 也不进候选——内容已经收编。纯函数，单测直调。
pub(crate) fn ngram_candidates(
    texts: &[String],
    existing: &[String],
    min_count: usize,
    max_out: usize,
) -> Vec<String> {
    use std::collections::HashMap;

    let mut counts: HashMap<String, usize> = HashMap::new();
    for text in texts {
        let chars: Vec<char> = text.chars().collect();
        for len in 2..=6 {
            if chars.len() < len {
                continue;
            }
            for window in chars.windows(len) {
                let gram: String = window.iter().collect();
                if !is_candidate_gram(&gram) {
                    continue;
                }
                *counts.entry(gram).or_insert(0) += 1;
            }
        }
    }

    let mut qualifying: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(gram, count)| {
            *count >= min_count && !existing.iter().any(|snippet| snippet.contains(gram.as_str()))
        })
        .collect();
    // 极大性：先长后短，被已留长片段覆盖的子串丢弃。
    qualifying.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    let mut maximal: Vec<(String, usize)> = Vec::new();
    for (gram, count) in qualifying {
        if maximal
            .iter()
            .any(|(kept, _)| kept.contains(&gram))
        {
            continue;
        }
        maximal.push((gram, count));
    }
    // 按频次降序、同频按字典序，截断到 max_out。
    maximal.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    maximal.truncate(max_out);
    maximal.into_iter().map(|(gram, _)| gram).collect()
}

/// 候选片段形状：含至少一个 CJK 字符，且全部字符字母/数字（2–6 字由
/// 调用方的窗口长度保证）。
fn is_candidate_gram(gram: &str) -> bool {
    let mut has_cjk = false;
    for ch in gram.chars() {
        if is_cjk(ch) {
            has_cjk = true;
        } else if !ch.is_alphanumeric() {
            return false;
        }
    }
    has_cjk
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// 供设置页拉取候选（`picker.learnSnippets` 开着才扫描）。
pub(crate) fn learned_candidates(existing: &[String]) -> Vec<String> {
    let config = crate::config::ConfigStore::new().load();
    if !config.picker.learn_snippets {
        return Vec::new();
    }
    // 只扫语音听写原文（`source: None`），选区原文快照不当学习材料。
    let texts: Vec<String> = crate::history::HistoryManager::get_all()
        .into_iter()
        .filter(|item| item.source.is_none())
        .map(|item| item.text)
        .collect();
    ngram_candidates(&texts, existing, 3, 30)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn ngram_candidates_collects_frequent_cjk_fragments() {
        // 「张伟」出现 3 次 → 候选；「李雷」只 2 次 → 不够。
        let texts = s(&[
            "张伟你好今天开会",
            "麻烦转告张伟",
            "张伟下午来",
            "李雷在吗",
            "帮我叫李雷",
        ]);
        let out = ngram_candidates(&texts, &[], 3, 30);
        assert!(out.contains(&"张伟".to_string()), "got: {out:?}");
        assert!(!out.contains(&"李雷".to_string()), "got: {out:?}");
    }

    #[test]
    fn ngram_candidates_keeps_maximal_grams_only() {
        // 「北京天气」3 次 → 它的子串「北京」「京天」… 让位。
        let texts = s(&["北京天气不错", "北京天气如何", "看北京天气"]);
        let out = ngram_candidates(&texts, &[], 3, 30);
        assert!(out.contains(&"北京天气".to_string()), "got: {out:?}");
        assert!(!out.contains(&"北京".to_string()), "got: {out:?}");
    }

    #[test]
    fn ngram_candidates_skips_existing_coverage_and_punctuation_debris() {
        // 已有常用词「张伟你好」覆盖了它的全部子串：不再进候选。
        let texts = s(&["张伟你好", "张伟你好", "张伟你好"]);
        let out = ngram_candidates(&texts, &s(&["张伟你好"]), 3, 30);
        assert!(out.is_empty(), "got: {out:?}");
        // 含标点的窗口整只拒掉；纯片段（「好的」）仍然可以进。
        let noisy = s(&["嗯……好的！", "嗯……好的！", "嗯……好的！"]);
        let out = ngram_candidates(&noisy, &[], 3, 30);
        assert_eq!(out, vec!["好的".to_string()], "got: {out:?}");
    }

    #[test]
    fn focus_parse_round_trips() {
        assert_eq!(PickerFocus::parse("snippets"), PickerFocus::Snippets);
        assert_eq!(PickerFocus::parse("clipboard"), PickerFocus::Clipboard);
        assert_eq!(PickerFocus::parse("both"), PickerFocus::Both);
        assert_eq!(PickerFocus::parse("bogus"), PickerFocus::Snippets);
    }
}
