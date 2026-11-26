use crate::platform;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// Inject text into the focused application.
/// Windows/macOS: clipboard paste (best fidelity for CJK + multiline).
/// Hyprland: wl-copy --sensitive + Shift+Insert.
///
/// 剥掉绝不能进目标应用的控制字符：C0 里只保留制表 / 换行 / 回车（多行
/// 转写需要），其余连同 DEL / C1 一并去除——逐字键入到终端时 ESC 序列是
/// 实打实的注入面（0.15 审计 LOW）。`translate.rs` 写回结果也走这里。
///
/// 另含流式打字机（设计 2.3，[`FocusTypewriter`]）：ASR 增量差分打进焦点
/// （稳定前缀不动、修订退格改），取消 / 出错整段退掉。
pub(crate) fn strip_control_chars(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\t' | '\n' | '\r') || !c.is_control())
        .collect()
}

/// 注入结果见 [`InjectOutcome`]：`clipboard` 模式与 `auto` 兜底只保证文本
/// 进剪贴板（调用方发 `inject-fallback` 让 HUD 提示手动粘贴）。**失败契约**：
/// `Err` 时尽力把文本留在剪贴板（[`copy_to_clipboard_only`]），用户始终可以
/// 手动粘贴兜底。
pub fn inject_text_with_mode(text: &str, mode: &str) -> Result<InjectOutcome, String> {
    let _guard = inject_guard();
    let text = strip_control_chars(text);
    let text = text.as_str();
    if text.trim().is_empty() {
        return Ok(InjectOutcome::Injected);
    }
    let result = match mode {
        "type" => inject_text_typed(text).map(|_| InjectOutcome::Injected),
        "clipboard" => copy_to_clipboard_only(text).map(|_| InjectOutcome::Copied),
        "paste" => paste_text(text).map(|_| InjectOutcome::Injected),
        // `auto`（含未知值）：paste → type → clipboard 逐级兜底（设计 2.2）。
        _ => match paste_text(text) {
            Ok(()) => Ok(InjectOutcome::Injected),
            Err(paste_err) => {
                log::warn!("inject auto: paste failed ({paste_err}), trying typed input");
                match inject_text_typed(text) {
                    Ok(()) => Ok(InjectOutcome::Injected),
                    Err(type_err) => {
                        log::warn!("inject auto: typed failed ({type_err}), clipboard fallback");
                        copy_to_clipboard_only(text).map(|_| InjectOutcome::Copied)
                    }
                }
            }
        },
    };
    if result.is_err() {
        // 失败契约：文本留在剪贴板可手动粘贴（尽力而为，写不进就随它去）。
        let _ = copy_to_clipboard_only(text);
    }
    result
}

/// 注入结果：`Injected` = 文本已进目标应用；`Copied` = 只写了剪贴板，需要
/// 用户手动粘贴（`clipboard` 模式 / `auto` 兜底），调用方据此发
/// `inject-fallback` 软提示。
pub enum InjectOutcome {
    Injected,
    Copied,
}

/// 当前平台的粘贴注入（现有 `paste` 模式行为）。
fn paste_text(text: &str) -> Result<(), String> {
    if platform::is_hyprland_session() {
        return paste_via_hyprland(text);
    }
    paste_via_clipboard(text)
}

/// 键间节奏：SendInput 连发会被目标应用 / 输入法吞键（0.19.3 实测记事本 +
/// 中文输入法下，整串突发打法丢字率 ~75%，逐字 10ms 节奏 0 丢字）——流式
/// 打字机「丢最后一个字」的根因。退格 / 回车同节奏。
const KEY_PACE: Duration = Duration::from_millis(10);

/// 逐字键入（enigo unicode 输入，不碰剪贴板）：游戏 / 远程桌面 / 屏蔽粘贴
/// 的输入框。对中文不友好（部分场景依赖 IME 状态），帮助文案已写明。
/// 每字一个 [`KEY_PACE`] 间隔（防吞键），长文本慎用——长文本优先粘贴。
fn inject_text_typed(text: &str) -> Result<(), String> {
    let mut enigo =
        Enigo::new(&Settings::default()).map_err(|e| format!("keyboard backend failed: {e}"))?;
    type_text(&mut enigo, text, &mut EditProgress::default())
}

/// `enigo.text()` 只发 unicode 字符、`\n` 不会被目标应用当成回车——按行切
/// 开、行间真发 Return，多行转写才不丢换行（[`inject_text_typed`] 与
/// 流式打字机共用）。**逐字发送 + [`KEY_PACE`] 节奏**（整串突发会被吞键）。
/// `progress.added` 按图素簇记账：换行 = 1（一颗 Return），失败的 `text()`
/// 调用按 **0** 计——宁可回退时少退留垃圾，不可多退吃用户原文。
fn type_text(kb: &mut Enigo, text: &str, progress: &mut EditProgress) -> Result<(), String> {
    let mut first = true;
    for line in text.split('\n') {
        if !first {
            kb.key(Key::Return, Direction::Click)
                .map_err(|e| e.to_string())?;
            progress.added += 1;
            thread::sleep(KEY_PACE);
        }
        first = false;
        let line = line.strip_suffix('\r').unwrap_or(line);
        for ch in line.chars() {
            kb.text(&ch.to_string()).map_err(|e| e.to_string())?;
            thread::sleep(KEY_PACE);
        }
        if !line.is_empty() {
            progress.added += grapheme_count(line);
        }
    }
    Ok(())
}

/// 只写剪贴板、不发粘贴按键（`clipboard` 模式与失败契约的兜底）。
pub fn copy_to_clipboard_only(text: &str) -> Result<(), String> {
    if platform::is_hyprland_session() {
        return hyprland_set_clipboard(text);
    }
    crate::clipboard::mark_self_write(text);
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("clipboard write failed: {e}"))
}

fn paste_via_clipboard(text: &str) -> Result<(), String> {
    // 自写抑制：注入用的写剪贴板不进最近剪贴板历史（自产自销）。**写入前**
    // 登记——`WM_CLIPBOARDUPDATE` 是异步通知，成功后才登记会留抢先窗口。
    crate::clipboard::mark_self_write(text);
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("clipboard write failed: {e}"))?;

    thread::sleep(Duration::from_millis(40));

    // Ctrl+V on Windows/Linux, Cmd+V on macOS
    chord(modifier_key(), Key::Unicode('v'))?;

    thread::sleep(Duration::from_millis(50));
    Ok(())
}

fn paste_via_hyprland(text: &str) -> Result<(), String> {
    hyprland_set_clipboard(text)?;

    thread::sleep(Duration::from_millis(75));

    // Shift+Insert is the conventional paste on Hyprland GUI targets.
    chord(Key::Shift, Key::Insert)?;
    thread::sleep(Duration::from_millis(100));
    Ok(())
}

/// Write text into the Wayland clipboard via `wl-copy --sensitive` (Hyprland).
/// Public so the selection-translation flow (translate.rs) can set / restore
/// clipboard contents on the same path paste uses. 写入前登记自写抑制
/// （同 [`paste_via_clipboard`] 的理由）。
pub fn hyprland_set_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    crate::clipboard::mark_self_write(text);
    let mut child = Command::new("wl-copy")
        .arg("--sensitive")
        .env("XDG_SESSION_TYPE", "wayland")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("wl-copy spawn failed: {e}"))?;

    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("wl-copy write failed: {e}"))?;
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("wl-copy failed".into());
    }
    Ok(())
}

/// Ctrl on Windows/Linux, Cmd on macOS.
fn modifier_key() -> Key {
    if cfg!(target_os = "macos") {
        Key::Meta
    } else {
        Key::Control
    }
}

/// Press `modifier` down, tap `key`, release `modifier` (the clipboard chord
/// pattern used by copy / paste). No sleeps here: callers own their settle
/// delays.
fn chord(modifier: Key, key: Key) -> Result<(), String> {
    let mut enigo =
        Enigo::new(&Settings::default()).map_err(|e| format!("keyboard backend failed: {e}"))?;
    enigo
        .key(modifier, Direction::Press)
        .map_err(|e| e.to_string())?;
    enigo
        .key(key, Direction::Click)
        .map_err(|e| e.to_string())?;
    enigo
        .key(modifier, Direction::Release)
        .map_err(|e| e.to_string())
}

/// Simulate the platform copy chord (Ctrl+C / Cmd+C) so the foreground app
/// writes its current selection to the clipboard. Used by the selection
/// translation flow (translate.rs); deliberately does not touch clipboard
/// contents itself.
pub fn simulate_copy() -> Result<(), String> {
    chord(modifier_key(), Key::Unicode('c'))
}

/// Simulate the platform paste chord *without* writing the clipboard: callers
/// that manage clipboard save/restore themselves (translate.rs) use this so
/// they can restore the original clipboard content afterwards.
pub fn simulate_paste() -> Result<(), String> {
    if platform::is_hyprland_session() {
        return chord(Key::Shift, Key::Insert);
    }
    chord(modifier_key(), Key::Unicode('v'))
}

/// 粘贴图片到当前焦点应用（写剪贴板 + 平台粘贴键）。图片只能走剪贴板粘贴
/// ——`inject.mode` 的逐字键入对二进制内容无意义。失败契约同文本注入：写入
/// 先于按键，粘贴键失败时图片仍留在剪贴板（[`simulate_paste`] 的调用方同理），
/// 用户始终可以手动粘贴兜底。
pub fn paste_image(img: &image::RgbaImage) -> Result<(), String> {
    let _guard = inject_guard();
    let hyprland = platform::is_hyprland_session();
    crate::clipboard::write_clipboard_image(img)?;
    thread::sleep(Duration::from_millis(if hyprland { 75 } else { 40 }));
    simulate_paste()?;
    thread::sleep(Duration::from_millis(if hyprland { 100 } else { 50 }));
    Ok(())
}

/// 流式打字机的启用口径（纯转写）：设置开 + 非「仅剪贴板」+ 润色 / 翻译都关。
/// 流式打的是 ASR 直出文本；润色 / 翻译的成稿是整体替换，v1 不掺和——开着
/// 就自动退回整段注入，打字机不做「先打原文再全量重打」的跳变体验。
pub(crate) fn stream_typing_allowed(
    stream_setting: bool,
    inject_mode: &str,
    refine_enabled: bool,
    translate_output: bool,
) -> bool {
    stream_setting && inject_mode != "clipboard" && !refine_enabled && !translate_output
}

/// 全部注入通道共用的串行锁：流式打字机的逐键键入与整体注入（picker 粘贴 /
/// 会话终稿）并发时两路 enigo 会交织进同一输入框，锁内一次只发一路。锁序：
/// 打字机句柄锁 → 本锁（无反序路径）。
static INJECT_LOCK: Mutex<()> = Mutex::new(());

fn inject_guard() -> std::sync::MutexGuard<'static, ()> {
    INJECT_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 图素簇计数：退格契约 =「目标应用一次 Backspace 删一个图素簇」（DirectWrite /
/// RichEdit / 浏览器皆如此）。按 Unicode char 计会把 ZWJ emoji / 组合附标
/// 多退，吃掉共享前缀甚至用户原文。
fn grapheme_count(s: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    s.graphemes(true).count()
}

/// 已发出的按键进度（图素簇口径）：部分失败时据此整段回退，绝不按旧记账
/// 多退。`added` 里失败的 `text()` 调用按 0 计（见 [`type_text`]）。
#[derive(Default)]
struct EditProgress {
    backspaces: usize,
    added: usize,
}

/// 差分计划（纯函数）：把 `typed`（已打进焦点的内容）改成 `target` 需要
/// 退格的图素簇数 + 追加的尾巴。共享前缀原地不动；分叉处快速退格再重打——
/// 流式语音输入法「中间词修改」的实现口径。分界落在图素簇中间时整簇重打
/// （簇内不可拆；退格只在行尾生效，共享后缀不挪光标去保）。
pub(crate) fn edit_plan(typed: &str, target: &str) -> (usize, String) {
    use unicode_segmentation::UnicodeSegmentation;
    let typed_g: Vec<&str> = typed.graphemes(true).collect();
    let target_g: Vec<&str> = target.graphemes(true).collect();
    let mut shared = 0;
    while shared < typed_g.len()
        && shared < target_g.len()
        && typed_g[shared] == target_g[shared]
    {
        shared += 1;
    }
    (typed_g.len() - shared, target_g[shared..].concat())
}

fn press_backspaces(kb: &mut Enigo, n: usize, progress: &mut EditProgress) -> Result<(), String> {
    for _ in 0..n {
        kb.key(Key::Backspace, Direction::Click)
            .map_err(|e| e.to_string())?;
        progress.backspaces += 1;
        thread::sleep(KEY_PACE);
    }
    Ok(())
}

/// 整段退 `n` 个图素簇（回退 / 取消用）。**调用方须已持 [`INJECT_LOCK`]**
/// （[`FocusTypewriter::update`] / [`FocusTypewriter::abort`]），函数内不重入锁。
fn backspace_n(kb: &mut Enigo, n: usize) -> Result<(), String> {
    press_backspaces(kb, n, &mut EditProgress::default())
}

/// 流式假设归一（打字机记账与目标窗口内容对齐的前提）：剥控制字符 + 换行
/// 归一 + **去首尾空白**。去空白是必须的——ASR 转写末尾常带 `\n`，回车打进
/// 单行输入框不会落成可退格的字符，终稿 `.trim()` 的差分会把这笔记账退到
/// 真字上（丢最后一个字，0.19.2 实测）。归一后尾部空白从不上屏，差分自然
/// 对齐；首尾空白也不是转写内容。
fn normalize_hypothesis(hypothesis: &str) -> String {
    strip_control_chars(hypothesis)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

/// 流式打字机：把逐步增长 / 修订的转写假设逐字打进焦点窗口。增量到达走
/// [`Self::update`]（稳定前缀不动，修订退格改），终稿走 [`Self::finish`]，
/// 取消 / 失败走 [`Self::abort`] 整段退掉——「绝不注入用户已取消的文本」。
/// 与 `inject.mode=type` 同一注入通道（enigo unicode），不碰剪贴板。
pub(crate) struct FocusTypewriter {
    /// 已打进目标窗口的内容（控制字符剥除 + 换行归一后），退格数按图素簇计。
    typed: String,
    /// `abort` / 应用失败后置位：此后 [`Self::update`] 一律空操作。
    stopped: bool,
}

impl FocusTypewriter {
    pub(crate) fn new() -> Self {
        Self {
            typed: String::new(),
            stopped: false,
        }
    }

    /// 新假设到达：差分应用（退格修订 + 追加）。应用失败按**实际按键进度**
    /// 整段回退并 `stopped`（绝不按旧记账多退），返回 `Err` 供调用方记日志。
    pub(crate) fn update(&mut self, hypothesis: &str) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        let target = normalize_hypothesis(hypothesis);
        if target == self.typed {
            return Ok(());
        }
        let _guard = inject_guard();
        let (backspaces, tail) = edit_plan(&self.typed, &target);
        match self.apply(backspaces, &tail) {
            Ok(()) => {
                self.typed = target;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// 终稿收尾：与已打内容的差分（口水词清理等修订同样退格改）。
    pub(crate) fn finish(&mut self, final_text: &str) -> Result<(), String> {
        self.update(final_text)
    }

    /// 取消 / 显式回退：整段退掉已打内容，之后 [`Self::update`] 一律空操作。
    pub(crate) fn abort(&mut self) {
        let _guard = inject_guard();
        let on_screen = grapheme_count(&self.typed);
        self.typed.clear();
        self.stopped = true;
        self.undo_screen(on_screen);
    }

    /// 同步键入（刻意不 `spawn_blocking`）：增量必须按到达顺序落地，异步派发
    /// 会把修订打乱序；Enigo 每次新建而非长期持有（X11 后端非 `Send`，跨
    /// await 持有会破坏 `SharedTypewriter` 的 `Send`）。
    fn apply(&mut self, backspaces: usize, tail: &str) -> Result<(), String> {
        let mut progress = EditProgress::default();
        let mut kb = match Enigo::new(&Settings::default()) {
            Ok(kb) => kb,
            Err(e) => {
                return Err(self.recover(progress, format!("keyboard backend failed: {e}")));
            }
        };
        let result = press_backspaces(&mut kb, backspaces, &mut progress)
            .and_then(|_| type_text(&mut kb, tail, &mut progress));
        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(self.recover(progress, e)),
        }
    }

    /// 部分失败整段回退：屏幕实际内容 = typed − 已退格 + 已追加（失败的
    /// `text()` 调用按 0 计）。宁可少退留垃圾，不可多退吃用户原文。
    fn recover(&mut self, progress: EditProgress, cause: String) -> String {
        let on_screen = grapheme_count(&self.typed)
            .saturating_sub(progress.backspaces)
            .saturating_add(progress.added);
        self.typed.clear();
        self.stopped = true;
        self.undo_screen(on_screen);
        cause
    }

    /// 尽力退掉屏幕上 `on_screen` 个图素簇（调用方须已持 [`INJECT_LOCK`]）。
    fn undo_screen(&mut self, on_screen: usize) {
        if on_screen == 0 {
            return;
        }
        let mut kb = match Enigo::new(&Settings::default()) {
            Ok(kb) => kb,
            Err(e) => {
                log::warn!("typewriter undo failed: keyboard backend failed: {e}");
                return;
            }
        };
        if let Err(e) = backspace_n(&mut kb, on_screen) {
            log::warn!("typewriter undo failed: {e}");
        }
    }

    /// 已有内容打进焦点（终稿据此决定走差分收尾还是整体注入）。
    pub(crate) fn has_typed(&self) -> bool {
        !self.typed.is_empty()
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }
}

/// 多线程共享的打字机句柄（ASR 流回调与会话收尾各持一份）。
pub(crate) type SharedTypewriter = Arc<Mutex<FocusTypewriter>>;

/// 共享句柄的整段回退（护栏 Drop 用）。
pub(crate) fn abort_typewriter(tw: &SharedTypewriter) {
    tw.lock().unwrap_or_else(PoisonError::into_inner).abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 控制字符剥除：制表 / 换行 / 回车保留，ESC（终端序列引导符）、NUL、
    /// DEL 与 C1 一律去除——ESC 去掉后序列体只剩字面打印字符，不再构成
    /// 可执行的终端序列。
    #[test]
    fn strip_control_chars_keeps_layout_and_drops_escapes() {
        assert_eq!(strip_control_chars("a\tb\nc\rd"), "a\tb\nc\rd");
        assert_eq!(strip_control_chars("x\u{1b}[31my\u{0}z\u{7f}"), "x[31myz");
        assert_eq!(strip_control_chars("好\u{9b}嗯"), "好嗯");
    }

    /// 差分口径：稳定前缀不动，分叉处退格重打，退格数按图素簇计（CJK 同价）。
    #[test]
    fn edit_plan_keeps_shared_prefix_and_retypes_divergence() {
        // 纯追加：不退格。
        assert_eq!(edit_plan("你好", "你好世界"), (0, "世界".to_string()));
        // 中间词修订：退掉分叉的一个字，重打新尾巴。
        assert_eq!(
            edit_plan("今天天气好", "今天天气不错"),
            (1, "不错".to_string())
        );
        // 整段替换。
        assert_eq!(edit_plan("abc", "xyz"), (3, "xyz".to_string()));
        // 终稿比流式末尾少了空白（trim / 口水词清理）：只退格。
        assert_eq!(edit_plan("你好 ", "你好"), (1, String::new()));
        // 退格只在行尾生效：共享后缀不挪光标去保，整段退掉再重打尾巴。
        assert_eq!(edit_plan("嗯啊好", "好"), (3, "好".to_string()));
        // 退化输入。
        assert_eq!(edit_plan("abc", ""), (3, String::new()));
        assert_eq!(edit_plan("", "abc"), (0, "abc".to_string()));
        assert_eq!(edit_plan("同", "同"), (0, String::new()));
    }

    /// 退格契约 = 目标应用一次 Backspace 删一个图素簇：组合附标 / ZWJ emoji
    /// 各算一簇，绝不按标量多退。
    #[test]
    fn edit_plan_counts_grapheme_clusters_not_scalars() {
        // "cafe" + 组合尖音符 = 4 簇（é 算一簇），差分退 1 簇重打 "e"。
        assert_eq!(edit_plan("cafe\u{301}", "cafe"), (1, "e".to_string()));
        // ZWJ 家庭 emoji = 1 簇（5 个标量），修订只退 1 格。
        assert_eq!(
            edit_plan("前缀👨\u{200d}👩\u{200d}👧", "前缀新"),
            (1, "新".to_string())
        );
        assert_eq!(grapheme_count("👨\u{200d}👩\u{200d}👧"), 1);
        assert_eq!(grapheme_count("cafe\u{301}"), 4);
    }

    /// 回归（0.19.2 丢最后一个字）：ASR 尾部 `\n` 之类空白绝不进打字机记账
    /// ——否则终稿 `.trim()` 的差分会把回车的记账退到真字上（单行输入框里
    /// 回车不落成字符，多退的一格吃掉「下」）。
    #[test]
    fn trailing_whitespace_never_becomes_phantom_keystrokes() {
        assert_eq!(normalize_hypothesis("我看一下\n"), "我看一下");
        assert_eq!(normalize_hypothesis("我看一下 \r\n"), "我看一下");
        assert_eq!(normalize_hypothesis("\n好"), "好");
        assert_eq!(normalize_hypothesis("  看一下  "), "看一下");
        // 收尾差分为零：末次假设（归一）与终稿（trim）不再打架。
        let typed = normalize_hypothesis("我看一下\n");
        let final_text = "我看一下\n".trim().to_string();
        assert_eq!(edit_plan(&typed, &final_text), (0, String::new()));
    }

    /// 启用口径：仅纯转写 + 非仅剪贴板 + 设置开（设计取舍：润色 / 翻译是
    /// 成稿整体替换，不掺进流式）。
    #[test]
    fn stream_typing_requires_pure_transcription_mode() {
        assert!(stream_typing_allowed(true, "auto", false, false));
        assert!(stream_typing_allowed(true, "paste", false, false));
        assert!(stream_typing_allowed(true, "type", false, false));
        assert!(!stream_typing_allowed(false, "auto", false, false));
        assert!(!stream_typing_allowed(true, "clipboard", false, false));
        assert!(!stream_typing_allowed(true, "auto", true, false));
        assert!(!stream_typing_allowed(true, "auto", false, true));
    }
}
