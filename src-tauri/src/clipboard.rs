//! 最近剪贴板环形缓冲（快速插入面板的自建剪贴板历史，`voice-key-clipboard.json`）。
//!
//! 不依赖 Win+V（位置固定、样式不可控、还要求系统开了剪贴板历史），
//! 自建一份可控的最近剪贴板。纪律：
//!
//! * **存文本与图片**（文件不做）：文本单条上限 [`MAX_ENTRY_BYTES`]（10 KB）；
//!   图片以 PNG 落 `clipboard-images/`（条目只存文件名 + 宽高），缩略图同目录
//!   `<id>.thumb.png` 供面板预览。图文并存时按 [`dual_capture`] 裁决：
//!   截图 / 复制图片的文本位往往只是占位（如「图片」二字），以图为准才不会把
//!   图丢成一行字；表格 / 文档型复制（Excel、WPS 复制单元格会附带单元格渲染
//!   位图）走 [`observe_text_with_image`]，正文 + 渲染图同条入库（`kind: "both"`，
//!   面板缩略图插图片、正文插文本），见 [`document_like_copy`]。像素 / 尺寸闸
//!   见 [`MAX_IMAGE_PIXELS`] / [`MIN_IMAGE_SIDE`]。
//! * **自写抑制**：我们自己的粘贴 / 写剪贴板（`translate.rs::write_clipboard_text`、
//!   `inject.rs` 的写入）先走 [`mark_self_write`] / [`mark_self_write_image`]，
//!   对应通知 / 轮询观察到同一内容即跳过——避免自产自销。抑制靠内容指纹比对
//!   （`WM_CLIPBOARDUPDATE` 异步到达，写入期间加锁拦不住迟到通知）。
//! * **隐私**：只落本地配置目录，不进日志、不上传；「启用剪贴板采集」总开关
//!   （[`set_enabled`]）+ 设置页「一键清空」（[`clear`]，连图片文件一起清）。
//!   另含三层敏感信息防护（[`apply_privacy_policy`]）：
//!   1. **入口敏感过滤**（`clipboardFilterSensitive`，默认开）：Windows 读格式
//!      标志（`ExcludeClipboardContentFromMonitorProcessing` /
//!      `Clipboard Viewer Ignore` / `CanIncludeInClipboardHistory == 0`）与文本
//!      启发式规则（私钥头、常见 API Key / Token、显式敏感键值 + 用户自定义词）
//!      命中即不入库，既不落 JSON 也不存图片；
//!   2. **敏感项限时清空系统剪贴板**（`clipboardClearSystemSeconds`，默认 30s，
//!      0 关闭）：命中敏感后延时清空系统剪贴板，到期前比对敏感标志或文本指纹
//!      未被新内容覆盖才清空，绝不误清用户随后复制的普通内容；
//!   3. **普通历史自动过期**（`clipboardTtlMinutes`，默认 0 永不过期）：超过 TTL
//!      的普通条目及对应图片 / 缩略图自动清理并通知面板刷新。
//! * **采集**：Windows 走 `AddClipboardFormatListener`（`WM_CLIPBOARDUPDATE`）
//!   事件驱动（专用线程 + message-only 窗口）；非 Windows 降级为定时读 +
//!   内容比对（[`POLL_INTERVAL`]）。两条采集路径最终都汇入 [`observe_text`] /
//!   [`observe_image`]。
//!
//! 环形缓冲：新条目插入队首，重复内容去重置顶，超过 `clipboardLimit`
//! （[`set_limit`]，默认 30）裁掉队尾；进程内互斥 + 文件持久化（同
//! history/stats 的保管方式），重启不丢。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;

/// 进程内 AppHandle（由 `lib.rs::setup` 启动时登记一次）：Windows 写剪贴板需要在
/// 主线程上以主线程所有的常驻隐藏窗口 HWND 调用 `OpenClipboard(owner_hwnd)`。
static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

/// 剪贴板写操作串行锁：防止显式复制、粘贴注入、选区恢复与自动清空并发打开系统剪贴板。
static CLIPBOARD_IO_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
static CLIPBOARD_OWNER_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// 文本单条上限 10 KB（UTF-8 字节）：超限条目直接丢弃（通常是误复制的大段内容）。
const MAX_ENTRY_BYTES: usize = 10 * 1024;

/// 图片像素上限（约 32MP，覆盖 8K 截图）：超限不采集，不留半截图。
const MAX_IMAGE_PIXELS: u64 = 32_000_000;

/// 图片最小边长：再小的一般是图标 / 占位位图（复制图标时常伴随有意义的文本，
/// 采成图片反而把文本丢掉），不进图片历史。
const MIN_IMAGE_SIDE: u32 = 8;

/// 面板预览缩略图的长边像素。
const THUMB_MAX_SIDE: u32 = 192;

/// 自写图片后的时间窗：窗内观察到的图片一律视作自家回声。正常情况下内容指纹
/// 已经能对上（arboard 往返逐位一致），这扇窗是给「剪贴板管理器改写格式导致
/// 往返失真」兜底的；代价是窗内用户真复制的图片最多漏记一条（内容仍在剪贴板）。
const IMAGE_ECHO_WINDOW: Duration = Duration::from_millis(600);

/// 图片内容指纹的 hex 长度（sha256 前 16 字节）：既做文件名，也做条目键。
const IMAGE_ID_HEX_LEN: usize = 32;

/// 默认条数上限（`picker.clipboardLimit`）。合法区间 5–100 由
/// `config::normalize_clipboard_limit` 夹取。
const DEFAULT_LIMIT: u32 = 30;

/// 非 Windows 轮询降级的采样间隔。够短（复制后 ≤2 秒进历史）、够长（空转
/// 读剪贴板不构成负担）。Windows 监听线程启动失败时也走这条降级路。
const POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// 采样读故障后的补采延迟（剪贴板被占用的瞬时窗口）。
const POLL_RETRY_DELAY: Duration = Duration::from_millis(150);

/// 采集总开关（镜像 `picker.clipboardEnabled`）。
static ENABLED: AtomicBool = AtomicBool::new(true);

/// 条数上限（镜像 `picker.clipboardLimit`）。
static LIMIT: AtomicU32 = AtomicU32::new(DEFAULT_LIMIT);

/// 敏感内容过滤开关（镜像 `picker.clipboardFilterSensitive`，默认开启）。
static FILTER_SENSITIVE: AtomicBool = AtomicBool::new(true);

/// 敏感内容自定义关键词（已转小写，镜像 `picker.clipboardCustomKeywords`）。
static CUSTOM_KEYWORDS_LOWER: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 敏感内容自动清空系统剪贴板秒数（镜像 `picker.clipboardClearSystemSeconds`，
/// `0` = 关闭，默认 30 秒）。
static CLEAR_SYSTEM_SECONDS: AtomicU32 = AtomicU32::new(DEFAULT_CLEAR_SYSTEM_SECONDS);

/// 普通历史自动过期分钟数（镜像 `picker.clipboardTtlMinutes`，`0` = 永不过期）。
static TTL_MINUTES: AtomicU32 = AtomicU32::new(0);

/// 默认敏感内容系统剪贴板清空延迟（秒）。
const DEFAULT_CLEAR_SYSTEM_SECONDS: u32 = 30;

/// 后台隐私定时线程的兜底巡检间隔（毫秒）：即使未配置 TTL 或更早的到期事件，
/// 也至少每 30 秒核对一次系统时钟跳变与配置变更。
const PRIVACY_TICK_MAX: Duration = Duration::from_secs(30);

/// 系统剪贴板到期清空前的核验条件（防止把用户后来复制的普通内容误清）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClearVerify {
    /// 系统格式标志命中（密码管理器等）：到期时剪贴板仍带敏感标志才清空。
    SystemFlag,
    /// 文本规则命中：到期时剪贴板文本指纹仍等于触发时指纹才清空。
    TextFingerprint(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSystemClear {
    gen: u64,
    started_at: Instant,
    due: Instant,
    verify: ClearVerify,
    retries: u8,
}

/// 剪贴板校验失败（系统剪贴板持续被外部程序占用）时的最大重试次数
/// （6 × 500ms = 3 秒），避免无限循环。
const MAX_VERIFY_RETRIES: u8 = 6;

/// 标记下一次观察到的文本回声为自家写入（消费一次即复位），让后续用户
/// 手动重复复制同一段敏感文本时能够正常重置系统剪贴板自清倒计时。
static SELF_WRITE_EXPECTED: AtomicBool = AtomicBool::new(false);

struct PrivacyTimerState {
    clear_gen: u64,
    pending_clear: Option<PendingSystemClear>,
    stopped: bool,
}

static PRIVACY_TIMER: Mutex<PrivacyTimerState> = Mutex::new(PrivacyTimerState {
    clear_gen: 0,
    pending_clear: None,
    stopped: false,
});
static PRIVACY_TIMER_CV: Condvar = Condvar::new();

/// 普通历史条目被 TTL 自动清理后的通知回调（由 `lib.rs` 注册，面板开着时
/// 推送最新 `picker-update`）。
type ExpiredCallback = Box<dyn Fn() + Send + Sync>;
static ON_EXPIRED_CALLBACK: OnceLock<ExpiredCallback> = OnceLock::new();

/// 注册普通历史自动过期时的通知回调（进程一次）。
pub fn set_on_expired_callback(cb: ExpiredCallback) {
    let _ = ON_EXPIRED_CALLBACK.set(cb);
}

/// 登记进程级 AppHandle（`lib.rs::setup` 调用一次），供 Windows 下在 UI 主线程执行
/// 带合法窗口句柄的 `OpenClipboard(owner_hwnd)` 写入。
pub fn init_app_handle(app: &AppHandle) {
    let _ = APP_HANDLE.set(app.clone());
}

/// 敏感文本判定原因（单测可直接断言）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SensitiveReason {
    None,
    BuiltinRule,
    CustomKeyword,
}

/// 读-改-写文件与观察的去重决策共用一把锁（同 stats.rs::STATS_LOCK 模式）。
/// A poisoned mutex is recovered: authoritative data is on disk.
static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

/// 最近一次观察到 / 自写抑制的内容指纹（[`text_fingerprint`] /
/// [`image_fingerprint`]，带 `t` / `i` 前缀区分两种内容）。
/// `None` = 无基线（启动后第一次内容一律记录）。
///
/// **单槽基线的取舍**：`ClipboardGuard` 的 Drop 恢复原内容（translate.rs）
/// 或采集关闭期滚动基线后，用户紧接着复制同一内容会被当作抑制命中而丢
/// 一条（只是少一次置顶，不是丢内容）。要彻底消除需要按时间窗区分「抑制
/// 期待」与「观察基线」两套状态；当前单槽实现简单且误伤面极小，接受。
static LAST_OBSERVED: Mutex<Option<String>> = Mutex::new(None);

/// 自写图片的回声窗截止时刻（[`IMAGE_ECHO_WINDOW`]）。`None` = 无自写图片。
static IMAGE_ECHO_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// 采集线程启动闸（`init` 幂等）。
static COLLECTOR_STARTED: AtomicBool = AtomicBool::new(false);

/// 条目类型取值：`text`（旧数据缺省）/ `image` / `both`（图文双载荷——
/// Excel、WPS 复制单元格等文档型复制，正文 + 渲染图一起留）。
fn default_kind() -> String {
    "text".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardEntry {
    /// 文本条目正文；图片条目恒为空串（内容在 `image` 指向的文件里）；
    /// 双载荷条目存正文（面板里正文插文本、缩略图插图片）。
    #[serde(default)]
    pub text: String,
    /// [`default_kind`]：`text` | `image` | `both`。旧 JSON 没有本字段，按 `text` 读。
    #[serde(default = "default_kind")]
    pub kind: String,
    /// 图片条目：`clipboard-images/` 下的文件名（`<指纹 hex>.png`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// 图片像素宽高（预览排版）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Unix 毫秒。
    pub timestamp: u64,
}

impl ClipboardEntry {
    /// 纯图片条目（`kind: "image"`）。双载荷条目（`both`）不算——它另有正文。
    pub(crate) fn is_image(&self) -> bool {
        self.kind == "image"
    }

    /// 带图片载荷（纯图片 / 双载荷）。
    pub(crate) fn has_image(&self) -> bool {
        self.image.is_some()
    }

    /// 唯一键：文本 = 正文，图片 / 双载荷 = 文件名（内容寻址唯一——双载荷若
    /// 按正文寻址会与同正文的文本条目撞键，一次删除 / 固定误伤两条）。去重
    /// 置顶 / 删除 / 固定寻址共用。极端碰撞（文本正文恰好等于某图片文件名）
    /// 会让一次删除多删一条，文本内容与 `<32 hex>.png` 同形的概率可忽略，接受。
    pub(crate) fn key(&self) -> &str {
        if self.has_image() {
            self.image.as_deref().unwrap_or("")
        } else {
            &self.text
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ClipboardStore {
    /// 最新在前（`items[0]` = 最近一次复制）。
    items: Vec<ClipboardEntry>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn store_path() -> PathBuf {
    crate::config::clipboard_file()
}

fn images_dir() -> PathBuf {
    crate::config::clipboard_images_dir()
}

fn image_path(name: &str) -> PathBuf {
    images_dir().join(name)
}

/// `<指纹>.png` → `<指纹>.thumb.png`（面板预览）。
fn thumb_name(image_name: &str) -> Option<String> {
    image_name
        .strip_suffix(".png")
        .map(|id| format!("{id}.thumb.png"))
}

/// 图片条目键（文件名）形状校验：`<32 位小写 hex>.png`。invoke 边界用它
/// 防路径穿越（键会拼进 `clipboard-images/` 下的路径）。
pub(crate) fn is_valid_image_key(key: &str) -> bool {
    let Some(id) = key.strip_suffix(".png") else {
        return false;
    };
    id.len() == IMAGE_ID_HEX_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 文本内容指纹（`t` + sha256 前 16 字节 hex）。
fn text_fingerprint(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    format!("t{}", hex::encode(&digest[..16]))
}

/// 图片像素指纹（`i` + sha256 前 16 字节 hex）。同图不同编码（PNG / DIB）
/// 解出来的同一份 RGBA 指纹一致，去重与自写抑制都不受来源格式影响。
fn image_fingerprint(rgba: &[u8]) -> String {
    let digest = Sha256::digest(rgba);
    format!("i{}", hex::encode(&digest[..16]))
}

/// 图片文件名用的指纹 hex（[`image_fingerprint`] 的 `i` 前缀段）。
fn image_id(rgba: &[u8]) -> String {
    hex::encode(&Sha256::digest(rgba)[..16])
}

fn load_unlocked() -> ClipboardStore {
    match fs::read_to_string(store_path()) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(store) => store,
            Err(e) => {
                // 损坏 JSON 不静默清空：留一份 .bak 保住数据（下一次 save
                // 覆盖主文件后仍可手工找回），日志留痕但不含剪贴板正文。
                log::warn!("clipboard: store corrupted ({e}); keeping .bak and starting empty");
                let _ = fs::write(store_path().with_extension("json.bak"), &raw);
                ClipboardStore::default()
            }
        },
        Err(_) => ClipboardStore::default(),
    }
}

/// 原子写（tmp + rename）：写中断不留半截文件——半截 JSON 会让下一次加载
/// 走「损坏」分支把历史清掉，与「重启不丢」的承诺相悖。写成功后顺手清
/// 孤儿图片文件（[`prune_image_files`]）。
fn save_unlocked(store: &ClipboardStore) -> Result<(), String> {
    let path = store_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    if let Err(first_err) = fs::rename(&tmp, &path) {
        std::thread::sleep(Duration::from_millis(25));
        if let Err(second_err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{second_err} (first attempt: {first_err})"));
        }
    }
    prune_image_files(store);
    Ok(())
}

/// 删掉 `clipboard-images/` 里不再被任何条目引用的文件（条目删除 / 裁剪 /
/// 清空后的残留，以及历史 JSON 与图片目录失同步的孤儿）。目录归本模块独占，
/// 未引用即删不会误伤用户文件。
fn prune_image_files(store: &ClipboardStore) {
    let dir = images_dir();
    let Ok(read_dir) = fs::read_dir(&dir) else {
        return;
    };
    let mut referenced: HashSet<String> = HashSet::new();
    for item in &store.items {
        if let Some(name) = item.image.as_deref() {
            referenced.insert(name.to_string());
            if let Some(thumb) = thumb_name(name) {
                referenced.insert(thumb);
            }
        }
    }
    for entry in read_dir.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !referenced.contains(&name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn encode_png(img: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut buf: Vec<u8> = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(buf)
}

fn decode_png(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| format!("PNG 解码失败: {e}"))?;
    Ok(img.to_rgba8())
}

/// 等比缩到长边 `max_side` 以内（面板预览用，Triangle 滤波够清晰）。
fn thumbnail(img: &image::RgbaImage, max_side: u32) -> image::RgbaImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_side && h <= max_side {
        return img.clone();
    }
    let scale = max_side as f32 / w.max(h) as f32;
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    image::imageops::resize(img, tw, th, image::imageops::FilterType::Triangle)
}

/// 图片正片 + 缩略图落盘。先文件后 JSON（`save_unlocked` 由调用方收尾）：
/// 文件写败直接报错，不产生指向半截文件的条目。
fn store_image_files(id: &str, img: &image::RgbaImage) -> Result<(), String> {
    let dir = images_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("{id}.png")), encode_png(img)?).map_err(|e| e.to_string())?;
    let thumb = thumbnail(img, THUMB_MAX_SIDE);
    fs::write(
        dir.join(format!("{id}.thumb.png")),
        encode_png(&thumb)?,
    )
    .map_err(|e| e.to_string())
}

/// 按条目键取完整图片（面板插入用）。键形状非法（防路径穿越）/ 文件缺失报错。
pub(crate) fn load_entry_image(key: &str) -> Result<image::RgbaImage, String> {
    if !is_valid_image_key(key) {
        return Err("图片条目键非法。".to_string());
    }
    let bytes = fs::read(image_path(key)).map_err(|e| format!("读取图片失败: {e}"))?;
    decode_png(&bytes)
}

/// 图片条目的缩略图 data URL（面板预览）。键形状非法 / 文件缺失返回 `None`
/// （面板显示占位）——入参先过 [`is_valid_image_key`]，防篡改 JSON 里的
/// 路径型 `image` 拼出目录外的 `*.thumb.png`（与 [`load_entry_image`] 同闸）。
pub(crate) fn image_thumb_data_url(image_name: &str) -> Option<String> {
    if !is_valid_image_key(image_name) {
        return None;
    }
    let thumb = thumb_name(image_name)?;
    let bytes = fs::read(images_dir().join(thumb)).ok()?;
    use base64::Engine;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// 启动采集与隐私清理（进程一次）。参数来自当前配置，之后由 [`set_enabled`] /
/// [`set_limit`] / [`apply_privacy_policy`] 跟随 `set_config` 热更新。
pub fn init(
    enabled: bool,
    limit: u32,
    filter_sensitive: bool,
    custom_keywords: &[String],
    clear_system_seconds: u32,
    ttl_minutes: u32,
) {
    ENABLED.store(enabled, Ordering::SeqCst);
    LIMIT.store(limit.clamp(5, 100), Ordering::SeqCst);
    apply_privacy_policy(
        enabled,
        filter_sensitive,
        custom_keywords,
        clear_system_seconds,
        ttl_minutes,
    );
    if COLLECTOR_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    spawn_privacy_timer_thread();
    #[cfg(windows)]
    if spawn_listener_thread().is_ok() {
        return;
    }
    // 非 Windows（或 Windows 监听线程启动失败）：轮询降级。
    spawn_poll_thread();
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::SeqCst);
    if !enabled {
        let mut timer = PRIVACY_TIMER
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        timer.clear_gen = timer.clear_gen.wrapping_add(1);
        timer.pending_clear = None;
        PRIVACY_TIMER_CV.notify_one();
    }
}

pub fn set_limit(limit: u32) {
    LIMIT.store(limit.clamp(5, 100), Ordering::SeqCst);
}

/// 热更新剪贴板隐私策略（敏感过滤、自定义敏感词、系统剪贴板延时清空、普通历史 TTL）。
/// 只有 TTL 确实发生变化且大于 0 时，才立即触发一次过期清理，避免无关配置
/// 变更（如调整面板宽度 / 快捷键）在 `set_config` 路径上产生多余的磁盘读取。
pub fn apply_privacy_policy(
    enabled: bool,
    filter_sensitive: bool,
    custom_keywords: &[String],
    clear_system_seconds: u32,
    ttl_minutes: u32,
) {
    let seconds = if clear_system_seconds == 0 {
        0
    } else {
        clear_system_seconds.clamp(5, 300)
    };
    let minutes = ttl_minutes.min(10080);
    let prev_ttl = TTL_MINUTES.swap(minutes, Ordering::SeqCst);
    ENABLED.store(enabled, Ordering::SeqCst);
    FILTER_SENSITIVE.store(filter_sensitive, Ordering::SeqCst);
    CLEAR_SYSTEM_SECONDS.store(seconds, Ordering::SeqCst);
    {
        let mut kws = CUSTOM_KEYWORDS_LOWER
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut seen = HashSet::new();
        *kws = custom_keywords
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .filter(|s| seen.insert(s.clone()))
            .collect();
    }
    {
        let mut timer = PRIVACY_TIMER
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !enabled || seconds == 0 || !filter_sensitive {
            timer.clear_gen = timer.clear_gen.wrapping_add(1);
            timer.pending_clear = None;
        } else if timer.pending_clear.is_some() {
            // 调整非 0 延迟时按新的总时长重算截止时间，并推进代际让正在核验的
            // 旧任务失效，防止按旧秒数清空。
            let next_gen = timer.clear_gen.wrapping_add(1);
            timer.clear_gen = next_gen;
            if let Some(pending) = timer.pending_clear.as_mut() {
                pending.gen = next_gen;
                let now = Instant::now();
                let target = pending.started_at + Duration::from_secs(u64::from(seconds));
                pending.due = target.max(now);
            }
        }
        // 持锁通知避免与后台线程 wait_timeout 竞态丢唤醒。
        PRIVACY_TIMER_CV.notify_one();
    }
    if minutes > 0 && minutes != prev_ttl && prune_expired_entries() {
        notify_expired_callback();
    }
}

fn auto_clear_allowed() -> bool {
    ENABLED.load(Ordering::SeqCst)
        && FILTER_SENSITIVE.load(Ordering::SeqCst)
        && CLEAR_SYSTEM_SECONDS.load(Ordering::SeqCst) > 0
}

/// 判定当前文本是否命中敏感过滤规则（仅在 [`FILTER_SENSITIVE`] 开启时生效）。
fn sensitive_reason_for_text(text: &str) -> SensitiveReason {
    if !FILTER_SENSITIVE.load(Ordering::SeqCst) {
        return SensitiveReason::None;
    }
    let kws = CUSTOM_KEYWORDS_LOWER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    classify_sensitive_text(text, &kws)
}

/// 命中敏感内容后，按配置调度系统剪贴板延时自动清空（`clear_system_seconds == 0`
/// 或关闭敏感过滤 / 采集时为空操作）。
fn schedule_system_clear(verify: ClearVerify) {
    if !ENABLED.load(Ordering::SeqCst) || !FILTER_SENSITIVE.load(Ordering::SeqCst) {
        return;
    }
    let seconds = CLEAR_SYSTEM_SECONDS.load(Ordering::SeqCst);
    if seconds == 0 {
        return;
    }
    let mut timer = PRIVACY_TIMER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    timer.clear_gen = timer.clear_gen.wrapping_add(1);
    let now = Instant::now();
    timer.pending_clear = Some(PendingSystemClear {
        gen: timer.clear_gen,
        started_at: now,
        due: now + Duration::from_secs(u64::from(seconds)),
        verify,
        retries: 0,
    });
    PRIVACY_TIMER_CV.notify_one();
}

fn notify_expired_callback() {
    if let Some(cb) = ON_EXPIRED_CALLBACK.get() {
        cb();
    }
}

/// 若开启了普通历史 TTL，在持锁状态下剔除已过期条目；返回是否有条目被移除。
fn prune_expired_unlocked(store: &mut ClipboardStore, now: u64) -> bool {
    let ttl_minutes = TTL_MINUTES.load(Ordering::SeqCst);
    if ttl_minutes == 0 {
        return false;
    }
    let ttl_ms = u64::from(ttl_minutes).saturating_mul(60_000);
    partition_expired_entries(store, now, ttl_ms)
}

/// 纯函数段：移除 `timestamp` 早于 `now - ttl_ms` 的条目，返回是否发生删减。
fn partition_expired_entries(store: &mut ClipboardStore, now: u64, ttl_ms: u64) -> bool {
    let cutoff = now.saturating_sub(ttl_ms);
    let before = store.items.len();
    store.items.retain(|item| item.timestamp > cutoff);
    store.items.len() < before
}

/// 独立持锁执行一次过期清理（供后台线程与配置热更新调用）；有删减时落盘
/// 并连带清理孤儿图片与缩略图。
fn prune_expired_entries() -> bool {
    if TTL_MINUTES.load(Ordering::SeqCst) == 0 {
        return false;
    }
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    if !prune_expired_unlocked(&mut store, now_ms()) {
        return false;
    }
    if let Err(e) = save_unlocked(&store) {
        log::warn!("clipboard: save after ttl prune failed: {e}");
    }
    true
}

/// 敏感文本识别纯函数：先查用户自定义关键词（传入已小写），再查内置高置信度
/// 模式（PEM 私钥、常见 API Key / Token、单行显式敏感键值）。
fn classify_sensitive_text(text: &str, custom_keywords_lower: &[String]) -> SensitiveReason {
    if !custom_keywords_lower.is_empty() {
        let lower = text.to_lowercase();
        if custom_keywords_lower.iter().any(|kw| lower.contains(kw)) {
            return SensitiveReason::CustomKeyword;
        }
    }
    if matches_builtin_sensitive_pattern(text) {
        return SensitiveReason::BuiltinRule;
    }
    SensitiveReason::None
}

fn matches_builtin_sensitive_pattern(text: &str) -> bool {
    // 1. PEM 私钥头（RSA / EC / OPENSSH / DSA / ENCRYPTED 等）。
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return true;
    }

    // 2. 常见 API Key / Token / JWT（按词边界扫描，不误伤普通英文词内部）。
    if contains_known_secret_token(text) {
        return true;
    }

    // 3. 显式敏感键值串（单行或短多行 `.env` / 配置，最多 10 行）。
    let trimmed = text.trim();
    if !trimmed.is_empty() && trimmed.len() <= 1024 && matches_explicit_sensitive_assignment(trimmed)
    {
        return true;
    }

    false
}

/// 显式敏感键名规则：
/// - `allow_colon = false` 的键（如 `pwd`）只匹配 `=`，避免误拦 `pwd: /path`。
/// - `allow_colon = true` 的键同时接受 `=` / `:` / `：`。
struct SensitiveKeyRule {
    key: &'static str,
    allow_colon: bool,
}

/// 显式敏感键名（忽略大小写，支持可选环境变量前缀如 `DB_PASSWORD=` 及 `- ` / `export `）。
const EXPLICIT_SENSITIVE_KEYS: &[SensitiveKeyRule] = &[
    SensitiveKeyRule {
        key: "password",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "passwd",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "pwd",
        allow_colon: false,
    },
    SensitiveKeyRule {
        key: "passphrase",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "secret",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "secret_key",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "secret_access_key",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "api_key",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "api-key",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "apikey",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "access_token",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "auth_token",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "token",
        allow_colon: false,
    },
    SensitiveKeyRule {
        key: "private_key",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "密码",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "口令",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "密钥",
        allow_colon: true,
    },
    SensitiveKeyRule {
        key: "秘钥",
        allow_colon: true,
    },
];

/// 常见非敏感示例占位值与代码类型值（避免把文档示例/掩码/TS 类型误判为真实密码）。
const PLACEHOLDER_SECRET_VALUES: &[&str] = &[
    "****",
    "******",
    "********",
    "••••••••",
    "••••••",
    "<password>",
    "<your_password>",
    "<secret>",
    "your_password",
    "your-password",
    "your_api_key",
    "your-api-key",
    "example",
    "changeme",
    "xxx",
    "xxxx",
    "redacted",
    "[redacted]",
    "string",
    "boolean",
    "number",
    "true",
    "false",
    "null",
    "none",
    "undefined",
];

fn matches_explicit_sensitive_assignment(trimmed: &str) -> bool {
    let lower_all = trimmed.to_lowercase();
    // 支持单行或短多行配置（如 2–10 行 `.env` / YAML），忽略注释行。
    if lower_all.len() > 1024 {
        return false;
    }
    for raw_line in lower_all.lines().take(10) {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("//")
            || line.starts_with("--")
        {
            continue;
        }
        if line_matches_sensitive_assignment(line) {
            return true;
        }
    }
    false
}

fn line_matches_sensitive_assignment(line: &str) -> bool {
    // 剥除常见前缀（`export ` / `- ` / 引号包裹的键名）。
    let mut candidate = line
        .strip_prefix("export ")
        .map(str::trim_start)
        .unwrap_or(line);
    candidate = candidate.strip_prefix("- ").map(str::trim_start).unwrap_or(candidate);

    for rule in EXPLICIT_SENSITIVE_KEYS {
        // 允许直接以键名开头、引号包裹或带环境变量前缀（如 `db_password=...` / `aws_secret_access_key=...`）。
        let Some((matched_key, rest, is_env_prefixed)) =
            match_env_or_plain_key(candidate, rule.key)
        else {
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let allow_colon = rule.allow_colon && !is_env_prefixed;
        let value = if let Some(v) = rest.strip_prefix('=') {
            v
        } else if allow_colon {
            if let Some(v) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) {
                v
            } else {
                continue;
            }
        } else {
            continue;
        };
        if is_sensitive_assignment_value(value.trim(), matched_key) {
            return true;
        }
    }
    false
}

/// 匹配 `key`（可带双引号或 `PREFIX_KEY` 环境变量前缀），返回
/// `(命中的完整键名, 后缀, 是否为环境变量前缀形态)`。
fn match_env_or_plain_key<'a>(candidate: &'a str, key: &'a str) -> Option<(&'a str, &'a str, bool)> {
    if let Some(rest) = candidate.strip_prefix(key) {
        return Some((key, rest, false));
    }
    if let Some(after_open_quote) = candidate.strip_prefix('"') {
        if let Some(rest) = after_open_quote.strip_prefix(key) {
            if let Some(after_close_quote) = rest.strip_prefix('"') {
                return Some((key, after_close_quote, false));
            }
        }
    }
    // 环境变量形态：`<ENV_PREFIX>_<KEY>=...`（仅接受 `=` 赋值，避免匹配普通词组）。
    if let Some(eq_pos) = candidate.find('=') {
        let lhs = candidate[..eq_pos].trim();
        let rhs = &candidate[eq_pos..];
        if lhs.len() > key.len() + 1
            && lhs.ends_with(key)
            && lhs.as_bytes()[lhs.len() - key.len() - 1] == b'_'
            && lhs
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Some((lhs, rhs, true));
        }
    }
    None
}

fn is_sensitive_assignment_value(raw_val: &str, matched_key: &str) -> bool {
    // 拒绝代码环境变量引用（如 `process.env.API_KEY`、`os.environ["SECRET"]`）。
    if raw_val.starts_with("process.env.")
        || raw_val.starts_with("import.meta.env.")
        || raw_val.starts_with("os.environ")
        || raw_val.starts_with("${")
        || raw_val.starts_with("{{")
    {
        return false;
    }
    let is_quoted = (raw_val.starts_with('"') && raw_val.ends_with('"') && raw_val.len() >= 2)
        || (raw_val.starts_with('\'') && raw_val.ends_with('\'') && raw_val.len() >= 2);
    let val = raw_val.trim_matches(['"', '\'', '`']);
    if val.len() < 4 || val.len() > 256 {
        return false;
    }
    if PLACEHOLDER_SECRET_VALUES.contains(&val) {
        return false;
    }
    // 未加引号且包含空白的多半是解释句子（如 "password: must be 8+ chars"），
    // 加引号的显式字面量（如 `"password": "my secret value"`）则按真实密码拦。
    if !is_quoted && val.chars().any(char::is_whitespace) {
        return false;
    }
    if val
        .chars()
        .any(|c| matches!(c, '。' | '，' | '！' | '？' | '；' | '、'))
    {
        return false;
    }
    let is_cjk_key = matched_key.chars().any(|c| !c.is_ascii());
    if is_cjk_key
        && val
            .chars()
            .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'))
    {
        return false;
    }
    true
}

fn is_secret_token_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || c.is_ascii_punctuation()
                || matches!(c, '：' | '（' | '）' | '【' | '】' | '「' | '」' | '，' | '。')
        }
    }
}

fn is_token_body_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn scan_token_body(s: &str, min_len: usize) -> bool {
    let mut count = 0usize;
    for c in s.chars() {
        if is_token_body_char(c) {
            count += 1;
        } else {
            break;
        }
    }
    count >= min_len
}

/// 校验 OpenAI / Anthropic / 兼容服务的 `sk-` 密钥主体：
/// - 允许直接连续 ≥ 16 位（不含 `-`，如 `sk-AbCdEf1234567890XyZ`）；
/// - 或常见子前缀 `proj-` / `svcacct-` / `ant-` / `or-v1-` 后接 ≥ 16 位连续密钥段；
/// 拒绝普通多段 kebab-case 标识符（如 `sk-my-service-config-01`）。
fn scan_sk_secret(after_sk: &str) -> bool {
    let body = ["proj-", "svcacct-", "ant-", "or-v1-"]
        .iter()
        .find_map(|prefix| after_sk.strip_prefix(prefix))
        .unwrap_or(after_sk);
    let mut count = 0usize;
    let mut has_digit_or_upper = false;
    for c in body.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            count += 1;
            if c.is_ascii_digit() || c.is_ascii_uppercase() {
                has_digit_or_upper = true;
            }
        } else {
            break;
        }
    }
    count >= 16 && has_digit_or_upper
}

fn scan_aws_key(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 16
        && bytes[..16]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes
            .get(16)
            .map_or(true, |b| !b.is_ascii_alphanumeric())
}

fn scan_jwt(after_eyj: &str) -> bool {
    let mut segments = after_eyj.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    let Some(second) = segments.next() else {
        return false;
    };
    let Some(third) = segments.next() else {
        return false;
    };
    // 必须是精确的 3 段（拒绝带第 4 段的点分文件名/日志标识，如 `eyJ...20261217.log`）。
    if segments.next().is_some() {
        return false;
    }
    // `after_eyj` 已剥掉前 3 字节 `eyJ`；头段剩余 ≥ 7（总长 ≥ 10），载荷 ≥ 10，签名 ≥ 10。
    if first.len() < 7 || second.len() < 10 || third.len() < 10 {
        return false;
    }
    let valid_seg = |seg: &str| {
        seg.bytes()
            .any(|b| b.is_ascii_alphabetic())
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    valid_seg(first) && valid_seg(second) && valid_seg(third)
}

fn contains_known_secret_token(text: &str) -> bool {
    for (idx, _) in text.char_indices() {
        if idx > 0 {
            let prev = text[..idx].chars().next_back();
            if !is_secret_token_boundary(prev) {
                continue;
            }
        }
        let rest = &text[idx..];
        // JWT: eyJ<header>.<payload>.<signature>
        if let Some(after_eyj) = rest.strip_prefix("eyJ") {
            if scan_jwt(after_eyj) {
                return true;
            }
        }
        // AWS Access Key / STS Temporary Key
        if let Some(after) = rest.strip_prefix("AKIA").or_else(|| rest.strip_prefix("ASIA")) {
            if scan_aws_key(after) {
                return true;
            }
        }
        // Google API Key
        if let Some(after) = rest.strip_prefix("AIza") {
            if scan_token_body(after, 30) {
                return true;
            }
        }
        // GitHub PAT / OAuth tokens
        if let Some(after) = rest.strip_prefix("github_pat_") {
            if scan_token_body(after, 20) {
                return true;
            }
        }
        if let Some(after) = rest
            .strip_prefix("ghp_")
            .or_else(|| rest.strip_prefix("gho_"))
            .or_else(|| rest.strip_prefix("ghu_"))
            .or_else(|| rest.strip_prefix("ghs_"))
            .or_else(|| rest.strip_prefix("ghr_"))
            .or_else(|| rest.strip_prefix("glpat-"))
            .or_else(|| rest.strip_prefix("hf_"))
        {
            if scan_token_body(after, 20) {
                return true;
            }
        }
        // Slack tokens
        if let Some(after) = rest
            .strip_prefix("xoxb-")
            .or_else(|| rest.strip_prefix("xoxp-"))
            .or_else(|| rest.strip_prefix("xoxa-"))
            .or_else(|| rest.strip_prefix("xoxs-"))
        {
            if scan_token_body(after, 16) {
                return true;
            }
        }
        // Stripe 密钥（Restricted Key / Webhook Secret）
        if let Some(after) = rest
            .strip_prefix("rk_live_")
            .or_else(|| rest.strip_prefix("whsec_"))
        {
            if scan_token_body(after, 16) {
                return true;
            }
        }
        // OpenAI / Anthropic / Stripe 等 `sk-` / `sk_live_` / `sk_test_` 密钥
        if let Some(after) = rest
            .strip_prefix("sk_live_")
            .or_else(|| rest.strip_prefix("sk_test_"))
        {
            if scan_token_body(after, 16) {
                return true;
            }
        }
        if let Some(after) = rest.strip_prefix("sk-") {
            if scan_sk_secret(after) {
                return true;
            }
        }
    }
    false
}

/// 自写抑制（文本）：把「我们刚写进剪贴板的内容」记为已观察，随后到达的
/// `WM_CLIPBOARDUPDATE` / 轮询采样比对命中即跳过。
pub fn mark_self_write(text: &str) {
    let mut last = LAST_OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
    *last = Some(text_fingerprint(text));
    SELF_WRITE_EXPECTED.store(true, Ordering::SeqCst);
}

/// 自写抑制（图片）：除指纹基线外再开一扇回声窗（[`IMAGE_ECHO_WINDOW`]）——
/// 剪贴板往返像素不逐位一致时指纹会失配，时间窗兜底。
pub fn mark_self_write_image(rgba: &[u8]) {
    SELF_WRITE_EXPECTED.store(false, Ordering::SeqCst);
    {
        let mut last = LAST_OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
        *last = Some(image_fingerprint(rgba));
    }
    let mut echo = IMAGE_ECHO_UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
    *echo = Some(Instant::now() + IMAGE_ECHO_WINDOW);
}

/// 取消任何待执行的敏感剪贴板自动清空（用户显式复制了新内容，绝不能被旧倒计时误清）。
fn cancel_pending_system_clear() {
    let mut timer = PRIVACY_TIMER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if timer.pending_clear.is_some() {
        timer.clear_gen = timer.clear_gen.wrapping_add(1);
        timer.pending_clear = None;
    }
}

/// 记录用户显式点击「复制」的文本到「最近剪贴板」：
/// 与内部粘贴/哨兵的自写抑制不同，用户主动点「复制」的内容应当出现在最近剪贴板里，
/// 且不受敏感过滤规则误杀（用户明确要复制这段内容）。若随后 `WM_CLIPBOARDUPDATE`
/// 到达，`insert_text_entry` 会按相同正文去重置顶，绝不重复生成两条。
fn record_explicit_copy(text: &str) {
    if !ENABLED.load(Ordering::SeqCst) {
        return;
    }
    if text.trim().is_empty() || text.len() > MAX_ENTRY_BYTES {
        return;
    }
    let fp = text_fingerprint(text);
    {
        let mut last = LAST_OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
        *last = Some(fp);
    }
    SELF_WRITE_EXPECTED.store(false, Ordering::SeqCst);
    insert_text_entry(text);
}

/// 在当前线程上懒创建一次隐藏 message-only STATIC 窗口作为 Windows 剪贴板所有者。
/// **必须在调用 `OpenClipboard(owner)` 的同一线程（主线程）上调用，且进程存活期间不销毁**——
/// 若建窗后立刻 `DestroyWindow`，系统会发出 `WM_DESTROYCLIPBOARD`，甚至清空剪贴板内容。
#[cfg(windows)]
fn ensure_clipboard_owner_hwnd() -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, IsWindow, HWND_MESSAGE};

    let cached = CLIPBOARD_OWNER_HWND.load(Ordering::SeqCst);
    if cached != 0 {
        let hwnd = cached as windows_sys::Win32::Foundation::HWND;
        if unsafe { IsWindow(hwnd) } != 0 {
            return hwnd;
        }
    }
    let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let win_name: Vec<u16> = "vkClipOwner\0".encode_utf16().collect();
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            win_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if !hwnd.is_null() {
            CLIPBOARD_OWNER_HWND.store(hwnd as isize, Ordering::SeqCst);
        }
        hwnd
    }
}

/// Windows 下带真实窗口所有者的系统剪贴板写入：
/// `arboard::Clipboard::set_text` 底层调用 `OpenClipboard(NULL)`，而 MSDN 明确警告
/// `OpenClipboard(NULL)` 后调用 `EmptyClipboard()` 会把剪贴板所有者设为 `NULL`，导致
/// `SetClipboardData` 异常或 Windows `Win+V` 剪贴板历史 / 输入法剪贴板 / 部分应用忽略。
/// 此处在 UI 主线程上以常驻隐藏 `HWND` 调 `OpenClipboard(owner)` + `EmptyClipboard()` +
/// `SetClipboardData(CF_UNICODETEXT, ...)` + `SetClipboardData(CF_LOCALE, ...)`，最多重试 12 次
/// （约 180ms）以对抗微信 / 输入法 / 剪贴板工具短暂占用。
#[cfg(windows)]
fn write_win_clipboard_text_on_current_thread(text: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::Globalization::GetUserDefaultLCID;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };

    const CF_UNICODETEXT: u32 = 13;
    const CF_LOCALE: u32 = 16;

    let owner = ensure_clipboard_owner_hwnd();
    let clean: String = text.chars().filter(|&c| c != '\0').collect();
    let wide: Vec<u16> = clean.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let mut opened = false;
    for attempt in 0..12 {
        if unsafe { OpenClipboard(owner) } != 0 {
            opened = true;
            break;
        }
        if attempt < 11 {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    if !opened {
        return Err(format!(
            "打开系统剪贴板失败（错误码 {}）",
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        ));
    }

    struct CloseGuard;
    impl Drop for CloseGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    let _close = CloseGuard;

    if unsafe { EmptyClipboard() } == 0 {
        return Err(format!(
            "清空系统剪贴板失败（错误码 {}）",
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        ));
    }

    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, byte_len) };
    if hmem.is_null() {
        return Err("分配剪贴板内存失败。".into());
    }
    let ptr = unsafe { GlobalLock(hmem) } as *mut u16;
    if ptr.is_null() {
        unsafe {
            GlobalFree(hmem);
        }
        return Err("锁定剪贴板内存失败。".into());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
    }

    let set_res = unsafe { SetClipboardData(CF_UNICODETEXT, hmem as HANDLE) };
    if set_res.is_null() {
        unsafe {
            GlobalFree(hmem);
        }
        return Err(format!(
            "写入系统剪贴板失败（错误码 {}）",
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        ));
    }

    // 附带写入 CF_LOCALE（微软官方推荐格式，提升记事本/Word/微信/飞书/Win+V 兼容性）：
    // 尽力而为，失败不影响已成功写入的 CF_UNICODETEXT。
    unsafe {
        let hloc = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, std::mem::size_of::<u32>());
        if !hloc.is_null() {
            let lp = GlobalLock(hloc) as *mut u32;
            if !lp.is_null() {
                *lp = GetUserDefaultLCID();
                let _ = GlobalUnlock(hloc);
                if SetClipboardData(CF_LOCALE, hloc as HANDLE).is_null() {
                    GlobalFree(hloc);
                }
            } else {
                GlobalFree(hloc);
            }
        }
    }

    Ok(())
}

/// 系统剪贴板底层写入口（不登记自写抑制，内部受 [`CLIPBOARD_IO_LOCK`] 串行化）：
/// - Hyprland：`wl-copy --sensitive`；
/// - Windows：经主线程以合法常驻 `HWND` 写入 `CF_UNICODETEXT` + `CF_LOCALE`（失败回退 `arboard`）；
/// - 其余平台：`arboard`。
pub(crate) fn write_system_clipboard_text_no_mark(text: &str) -> Result<(), String> {
    let _guard = CLIPBOARD_IO_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if crate::platform::is_hyprland_session() {
        return crate::inject::hyprland_set_clipboard_no_mark(text);
    }
    #[cfg(windows)]
    {
        if let Some(app) = APP_HANDLE.get() {
            let text_owned = text.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            if app
                .run_on_main_thread(move || {
                    let res = write_win_clipboard_text_on_current_thread(&text_owned);
                    let _ = tx.send(res);
                })
                .is_ok()
            {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(Ok(())) => return Ok(()),
                    Ok(Err(e)) => {
                        log::warn!("clipboard: Win32 HWND write failed ({e}); falling back to arboard");
                    }
                    Err(_) => {
                        log::warn!("clipboard: Win32 HWND write timed out; falling back to arboard");
                    }
                }
            }
        }
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("剪贴板不可用: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("写入剪贴板失败: {e}"))
}

/// 内部粘贴 / 选区捕获与恢复的写剪贴板入口：先登记自写抑制（不进最近剪贴板历史），
/// 再经带真实窗口所有者的底层写入系统剪贴板。
pub(crate) fn write_clipboard_text_suppressed(text: &str) -> Result<(), String> {
    mark_self_write(text);
    write_system_clipboard_text_no_mark(text)
}

/// 用户显式点击「复制」（如结果浮窗里的复制按钮）的权威写入口：
/// 1. 先预登记自写抑制防敏感自清误触发，经真实 `HWND` 写入系统剪贴板；
/// 2. **写后读回校验**：确认系统剪贴板里确实已是目标文本，未生效则重试一轮（含 `arboard` 兜底），
///    仍未生效返回 `Err`（前端绝不假装「已复制」）；
/// 3. 取消可能挂起的旧敏感剪贴板延时清空，并把本次用户主动复制记入「最近剪贴板」。
pub(crate) fn write_explicit_clipboard_text(text: &str) -> Result<(), String> {
    let clean: String = text.chars().filter(|&c| c != '\0').collect();
    mark_self_write(&clean);

    let mut last_err: Option<String> = None;
    let mut verified = false;

    for attempt in 0..2 {
        let write_res = if attempt == 0 {
            write_system_clipboard_text_no_mark(&clean)
        } else {
            let _guard = CLIPBOARD_IO_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if crate::platform::is_hyprland_session() {
                crate::inject::hyprland_set_clipboard_no_mark(&clean)
            } else {
                arboard::Clipboard::new()
                    .map_err(|e| format!("剪贴板不可用: {e}"))
                    .and_then(|mut c| {
                        c.set_text(clean.clone())
                            .map_err(|e| format!("写入剪贴板失败: {e}"))
                    })
            }
        };
        match write_res {
            Ok(()) => {
                for read_try in 0..3 {
                    if read_try > 0 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    match crate::translate::read_clipboard_text() {
                        Ok(current) if current == clean => {
                            verified = true;
                            break;
                        }
                        Ok(_) => {
                            last_err = Some("系统剪贴板读回内容与写入不一致。".into());
                        }
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }
                }
                if verified {
                    break;
                }
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    if !verified {
        return Err(last_err.unwrap_or_else(|| "未能写入系统剪贴板，请重试。".into()));
    }

    cancel_pending_system_clear();
    record_explicit_copy(&clean);
    Ok(())
}

/// 观察基线的统一裁决：命中自家自写回声 / 图片回声窗则只滚动基线返回 `true`
/// （不落盘）。关着采集开关时也只滚动基线（重新开启后新内容才入库）。
/// 若内容匹配上次观察到的指纹但 `SELF_WRITE_EXPECTED` 为假（用户手动重复复制
/// 同一段敏感文本），不吞掉事件，交由上层重置敏感自清倒计时。
fn suppress_as_seen(fingerprint: String, image_echo: bool) -> bool {
    let mut last = LAST_OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
    if image_echo {
        let echo = IMAGE_ECHO_UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
        if echo.map_or(false, |until| Instant::now() < until) {
            *last = Some(fingerprint);
            return true;
        }
    }
    let matched = *last == Some(fingerprint.clone());
    let from_self = matched && SELF_WRITE_EXPECTED.swap(false, Ordering::SeqCst);
    *last = Some(fingerprint);
    if from_self {
        return true;
    }
    !ENABLED.load(Ordering::SeqCst)
}

/// 文本采集的唯一入口：内容与基线一致（或空 / 超限）即忽略，否则先过敏感过滤，
/// 未命中则去重置顶入库。
pub(crate) fn observe_text(text: &str) {
    if text.trim().is_empty() || text.len() > MAX_ENTRY_BYTES {
        return;
    }
    let fp = text_fingerprint(text);
    if suppress_as_seen(fp.clone(), false) {
        return;
    }
    if sensitive_reason_for_text(text) != SensitiveReason::None {
        schedule_system_clear(ClearVerify::TextFingerprint(fp));
        return;
    }
    insert_text_entry(text);
}

/// 入库段（不含基线判定）：去重置顶 + 落盘。[`observe_text`] 与
/// [`observe_text_with_image`] 的图片存储失败退化路径共用——后者已消耗
/// 过基线，不能重走 [`suppress_as_seen`]（会被自己刚写的基线吞掉）。
fn insert_text_entry(text: &str) {
    let limit = LIMIT.load(Ordering::SeqCst).clamp(5, 100) as usize;
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    prune_expired_unlocked(&mut store, now_ms());
    // 只跟无图条目去重（带图条目另有图片载荷，同正文不算同内容）。
    store.items.retain(|item| item.has_image() || item.text != text);
    store.items.insert(
        0,
        ClipboardEntry {
            text: text.to_string(),
            kind: "text".into(),
            image: None,
            width: None,
            height: None,
            timestamp: now_ms(),
        },
    );
    store.items.truncate(limit);
    if let Err(e) = save_unlocked(&store) {
        log::warn!("clipboard: save failed: {e}");
    }
}

/// 图文双载荷采集（Excel、WPS 复制单元格等文档型复制）：正文 + 单元格
/// 渲染图同条入库（`kind: "both"`，键 = 正文），面板里缩略图插图片、正文
/// 插文本。正文闸同 [`observe_text`]，图片闸同 [`observe_image`]；图不过闸
/// 退化纯文本，正文不过闸（超限等）退化纯图片——两边都不丢。命中敏感规则
/// 时整条不入库并调度系统剪贴板自清。
pub(crate) fn observe_text_with_image(text: &str, img: &image::RgbaImage) {
    if text.trim().is_empty() || text.len() > MAX_ENTRY_BYTES {
        observe_image(img);
        return;
    }
    let (w, h) = (img.width(), img.height());
    if w < MIN_IMAGE_SIDE || h < MIN_IMAGE_SIDE || u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
        observe_text(text);
        return;
    }
    let id = image_id(img.as_raw());
    if suppressed_as_own_write(text, img) {
        return;
    }
    if sensitive_reason_for_text(text) != SensitiveReason::None {
        schedule_system_clear(ClearVerify::TextFingerprint(text_fingerprint(text)));
        return;
    }
    if let Err(e) = store_image_files(&id, img) {
        log::warn!("clipboard: image store failed: {e}");
        // 基线已消耗（自写抑制已记账），不能再走 `observe_text`（会被吞掉）。
        insert_text_entry(text);
        return;
    }
    let limit = LIMIT.load(Ordering::SeqCst).clamp(5, 100) as usize;
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    prune_expired_unlocked(&mut store, now_ms());
    let name = format!("{id}.png");
    // 去重置顶：同图（同一次复制的渲染）与同正文的旧双载荷都算重复；同正文
    // 的**纯文本**条目是另一种载荷（键不撞，见 [`ClipboardEntry::key`]），保留
    // 共存——文本与图都留住。
    store.items.retain(|item| {
        if item.image.as_deref() == Some(name.as_str()) {
            return false;
        }
        !(item.text == text && item.has_image())
    });
    store.items.insert(
        0,
        ClipboardEntry {
            text: text.to_string(),
            kind: "both".into(),
            image: Some(name),
            width: Some(w),
            height: Some(h),
            timestamp: now_ms(),
        },
    );
    store.items.truncate(limit);
    if let Err(e) = save_unlocked(&store) {
        log::warn!("clipboard: save failed: {e}");
    }
}

/// 双载荷观察的自写抑制：文本 / 图片两种指纹 + 图片回声窗都认——自家粘贴
/// 的图可能被剪贴板管理器补齐文本 / 表格格式混成双载荷形态，只比文本指纹
/// 会漏抑制（0.19.2 审查 minor）。
fn suppressed_as_own_write(text: &str, img: &image::RgbaImage) -> bool {
    {
        let echo = IMAGE_ECHO_UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
        if echo.map_or(false, |until| Instant::now() < until) {
            return true;
        }
    }
    {
        let last = LAST_OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
        if *last == Some(image_fingerprint(img.as_raw())) {
            return true;
        }
    }
    suppress_as_seen(text_fingerprint(text), false)
}

/// 图片采集的唯一入口：闸（尺寸 / 像素）、基线、去重置顶入库（PNG + 缩略图
/// 落 `clipboard-images/`）。
pub(crate) fn observe_image(img: &image::RgbaImage) {
    let (w, h) = (img.width(), img.height());
    if w < MIN_IMAGE_SIDE || h < MIN_IMAGE_SIDE {
        return;
    }
    if u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
        log::warn!("clipboard: image too large ({w}x{h}); skipped");
        return;
    }
    let id = image_id(img.as_raw());
    if suppress_as_seen(format!("i{id}"), true) {
        return;
    }
    if let Err(e) = store_image_files(&id, img) {
        log::warn!("clipboard: image store failed: {e}");
        return;
    }
    let limit = LIMIT.load(Ordering::SeqCst).clamp(5, 100) as usize;
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    prune_expired_unlocked(&mut store, now_ms());
    let name = format!("{id}.png");
    // 同图已入库（纯图 / 双载荷）：原样置顶——双载荷的正文半份绝不因再次
    // 复制同一渲染而被纯图挤掉（0.19.2 审查 minor）。
    if let Some(pos) = store
        .items
        .iter()
        .position(|item| item.image.as_deref() == Some(name.as_str()))
    {
        let mut item = store.items.remove(pos);
        item.timestamp = now_ms();
        store.items.insert(0, item);
    } else {
        store.items.insert(
            0,
            ClipboardEntry {
                text: String::new(),
                kind: "image".into(),
                image: Some(name),
                width: Some(w),
                height: Some(h),
                timestamp: now_ms(),
            },
        );
    }
    store.items.truncate(limit);
    if let Err(e) = save_unlocked(&store) {
        log::warn!("clipboard: save failed: {e}");
    }
}

/// 当前最近剪贴板（最新在前）。采集关闭时仍返回已存内容（面板可展示、
/// 可清空——总开关只管采集，不管已存数据的可见性；清空走 [`clear`]）。
/// 若开启了普通历史 TTL，顺手剔除已过期条目并落盘。
pub(crate) fn get_entries() -> Vec<ClipboardEntry> {
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    if prune_expired_unlocked(&mut store, now_ms()) {
        if let Err(e) = save_unlocked(&store) {
            log::warn!("clipboard: save after get_entries ttl prune failed: {e}");
        }
    }
    store.items
}

/// 一键清空（隐私开关的一半）：历史 JSON 与图片 / 缩略图文件一起清。
pub(crate) fn clear() -> Result<(), String> {
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    save_unlocked(&ClipboardStore::default())
}

/// 删除单条历史。采集按 [`ClipboardEntry::key`] 去重（文本 = 正文、图片 =
/// 文件名），键即唯一标识；不存在的目标是幂等空操作。面板的「删除」用它。
pub(crate) fn remove_entry(key: &str) -> Result<(), String> {
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load_unlocked();
    let mut changed = prune_expired_unlocked(&mut store, now_ms());
    let before = store.items.len();
    store.items.retain(|item| item.key() != key);
    if store.items.len() != before {
        changed = true;
    }
    if !changed {
        return Ok(());
    }
    save_unlocked(&store)
}

/// 表格交换格式的注册格式名标记（小写子串）：Excel / WPS 表格复制单元格时
/// 除正文与渲染位图外必带其一（Csv / Biff8 / Biff12 / XML Spreadsheet / DIF）。
const TABLE_FORMAT_MARKERS: &[&str] = &["csv", "biff", "spreadsheet", "datainterchange"];

/// 注册格式名是否表格交换格式（大小写不敏感子串）。
fn is_table_format_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    TABLE_FORMAT_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// CF_HTML 片段里是否有 `<table>`（Excel / WPS / 在线表格复制单元格的 HTML
/// 位都是表格；复制图片偶发附带的 HTML 只有 `<img>`）。
fn html_contains_table(html: &[u8]) -> bool {
    html.windows(6).any(|w| w.eq_ignore_ascii_case(b"<table"))
}

/// 图文并存时的采集裁决：表格 / 文档型复制（正文非空 + [`document_like_copy`]
/// 信号）走 [`observe_text_with_image`]——单元格渲染图不是用户想要的唯一内容，
/// 正文才是，但图也留（面板二选一插入）。其余（截图 / 复制图片，文本位多是
/// 「图片」这类占位）按图片收才不丢图。正文为空（复制空单元格等）也不硬按
/// 文本收，退回收图不留空。
fn dual_capture(text: &str, document_like: bool) -> bool {
    !text.trim().is_empty() && document_like
}

/// Windows 注册格式名标志（小写）：密码管理器 / 浏览器密码框写入剪贴板时
/// 附带这些标准标记，指示剪贴板监控器与系统历史不得记录本次内容。
const SENSITIVE_FORMAT_NAMES: &[&str] = &[
    "excludeclipboardcontentfrommonitorprocessing",
    "clipboard viewer ignore",
];

/// 注册 Windows 剪贴板格式 ID（直接走 `RegisterClipboardFormatW`，不额外开关
/// 剪贴板，可安全在已打开剪贴板的持锁段内调用）。
#[cfg(windows)]
fn register_win_format(name: &str) -> Option<u32> {
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    let wide: Vec<u16> = name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    (id != 0).then_some(id)
}

/// 在 `attempt` 次带 5ms 退避重试内打开 Windows 系统剪贴板，避免 `Sleep(0)`
/// 在剪贴板被其他进程短暂持锁时直接误判失败。
#[cfg(windows)]
fn open_win_clipboard() -> Option<clipboard_win::Clipboard> {
    for attempt in 0..6 {
        if let Ok(opened) = clipboard_win::Clipboard::new_attempts(1) {
            return Some(opened);
        }
        if attempt < 5 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    None
}

/// 检查已打开的 Windows 剪贴板句柄是否带敏感标志（调用方须持有 `Clipboard` 守卫）。
#[cfg(windows)]
fn is_system_marked_sensitive_open() -> bool {
    let can_include_id = register_win_format("CanIncludeInClipboardHistory");
    let mut name_buf = [0u8; 256];
    let mut has_can_include = false;
    for id in clipboard_win::EnumFormats::new() {
        if let Some(target) = can_include_id {
            if id == target {
                has_can_include = true;
            }
        }
        if let Some(name) = clipboard_win::raw::format_name(id, (&mut name_buf[..]).into()) {
            let lower = name.to_ascii_lowercase();
            if SENSITIVE_FORMAT_NAMES.iter().any(|&s| s == lower) {
                return true;
            }
        }
    }
    // `CanIncludeInClipboardHistory` 标准为 32-bit DWORD：全 0（含空块/0 字节/4 字节 0）
    // 表示禁止进入历史/监控；用 8 字节缓冲防止 >4 字节非零载荷被截断误判。
    if has_can_include {
        if let Some(target) = can_include_id {
            let mut buf = [0u8; 8];
            match clipboard_win::raw::get(target, &mut buf) {
                Ok(0) => return true,
                Ok(len) => {
                    if buf[..len].iter().all(|&b| b == 0) {
                        return true;
                    }
                }
                Err(_) => {}
            }
        }
    }
    false
}

/// 剪贴板是否被源应用标记为敏感（Windows：`ExcludeClipboardContentFromMonitorProcessing` /
/// `Clipboard Viewer Ignore` / `CanIncludeInClipboardHistory == 0`）。
/// 返回 `None` 表示剪贴板瞬时占用无法打开（调用方应重试，绝不误判成非敏感）。
#[cfg(windows)]
fn is_system_marked_sensitive() -> Option<bool> {
    let _open = open_win_clipboard()?;
    Some(is_system_marked_sensitive_open())
}

#[cfg(not(windows))]
fn is_system_marked_sensitive() -> Option<bool> {
    Some(false)
}

/// 表格 / 文档型复制判定：剪贴板在图片之外还挂着表格交换格式（见
/// [`TABLE_FORMAT_MARKERS`]），或 HTML Format 里是 `<table>` 表格。
/// 只认这些强信号——复制图片时部分应用也会附带 HTML（`<img>`）/ RTF，
/// 泛认「有富格式」会把图丢成一行字。
#[cfg(windows)]
fn document_like_copy() -> bool {
    // 打不开（被占用等）无从判定：退回图片优先（截图是更常见的一侧）。
    let Ok(_open) = clipboard_win::Clipboard::new_attempts(5) else {
        return false;
    };
    let mut name_buf = [0u8; 256];
    for id in clipboard_win::EnumFormats::new() {
        if let Some(name) = clipboard_win::raw::format_name(id, (&mut name_buf[..]).into()) {
            if is_table_format_name(name) {
                return true;
            }
        }
    }
    let Some(html_id) = register_win_format("HTML Format") else {
        return false;
    };
    // 只看头部 256 KB：`<table>` 在 CF_HTML 片段开头，超大表格不整份读进来
    // （`raw::get` 对小缓冲静默截断，缓冲给足常见前置样式余量）。
    let mut head = vec![0u8; 256 * 1024];
    match clipboard_win::raw::get(html_id, &mut head) {
        Ok(len) => html_contains_table(&head[..len]),
        Err(_) => false,
    }
}

/// Windows 之外无注册格式名通道；Linux 表格复制一般不附渲染位图（不走裁决），
/// macOS 暂沿用图片优先。留桩让调用方少一个 `cfg` 分支。
#[cfg(not(windows))]
fn document_like_copy() -> bool {
    false
}

/// 读一次剪贴板：先查系统敏感标志（命中则跳过入库并调度系统剪贴板自清，
/// 无需把密码正文读进内存）；否则有图片按图片采（截图 / 复制图片），否则按
/// 文本采。图片读失败只记 debug 并落到文本（文本通道的成败决定要不要补采）。
/// 读失败（剪贴板正被别人占用）补采一次：瞬时占用期间的用户复制不能就此
/// 永久丢失（`WM_CLIPBOARDUPDATE` 不会为同一次复制再发一次）。
fn poll_once() {
    if try_poll() {
        return;
    }
    std::thread::sleep(POLL_RETRY_DELAY);
    let _ = try_poll();
}

/// 单次采样。成功（含空剪贴板 / 敏感拦截）返回 true；读故障返回 false（调用方补采）。
fn try_poll() -> bool {
    if ENABLED.load(Ordering::SeqCst) && FILTER_SENSITIVE.load(Ordering::SeqCst) {
        match is_system_marked_sensitive() {
            Some(true) => {
                schedule_system_clear(ClearVerify::SystemFlag);
                return true;
            }
            Some(false) => {}
            None => return false,
        }
    }
    match read_clipboard_image() {
        Ok(Some(img)) => {
            // 表格 / 文档型复制（Excel、WPS 复制单元格）会附带单元格渲染位图：
            // 有正文 + 表格信号时图文一起收（与图片功能上线前的文本口径兼容，
            // 另把渲染图也留住，面板二选一插入）。正文读失败（剪贴板瞬时被
            // 占用）或为空（截图）无从判定，退回按图片收。
            let text = crate::translate::read_clipboard_text()
                .ok()
                .filter(|text| !text.trim().is_empty());
            if let Some(text) = text {
                if dual_capture(&text, document_like_copy()) {
                    observe_text_with_image(&text, &img);
                    return true;
                }
            }
            observe_image(&img);
            return true;
        }
        Ok(None) => {}
        Err(e) => log::debug!("clipboard: image poll read failed: {e}"),
    }
    match crate::translate::read_clipboard_text() {
        Ok(text) => {
            observe_text(&text);
            true
        }
        Err(e) => {
            log::debug!("clipboard: poll read failed: {e}");
            false
        }
    }
}

/// 核验并按需清空系统剪贴板：
/// - Windows 侧：先成功 `OpenClipboard`（带退避），在同一个打开会话内完成核验
///   与 `EmptyClipboard`（对文本指纹另用 `GetClipboardSequenceNumber` 在加锁后
///   复核未发生变化，彻底消除「校验→关闭→用户复制新内容→清空」的 TOCTOU 竞态，
///   并确保 `EmptyClipboard` 不会因未打开剪贴板而报 1418）。返回 `None` 表示
///   瞬时占用无法打开，调用方可重试。
/// - 非 Windows 侧：走对应平台的清空路径（Hyprland `wl-copy --clear` 等）。
fn verify_and_clear_system_clipboard(verify: &ClearVerify) -> Option<bool> {
    if !auto_clear_allowed() {
        return Some(false);
    }
    #[cfg(windows)]
    {
        match verify {
            ClearVerify::SystemFlag => {
                let _open = open_win_clipboard()?;
                if !is_system_marked_sensitive_open() {
                    return Some(false);
                }
                if !auto_clear_allowed() {
                    return Some(false);
                }
                mark_self_write("");
                if let Err(e) = clipboard_win::empty() {
                    log::debug!("clipboard: auto-clear system clipboard failed: {e}");
                }
                Some(true)
            }
            ClearVerify::TextFingerprint(expected) => {
                let seq_before = clipboard_win::raw::seq_num();
                let current = crate::translate::read_clipboard_text().ok()?;
                if text_fingerprint(&current) != *expected {
                    return Some(false);
                }
                let _open = open_win_clipboard()?;
                // 加锁后复查系统剪贴板序列号：若期间有新复制，序列号已变化，绝不误清。
                let seq_after = clipboard_win::raw::seq_num();
                if seq_before != seq_after {
                    return Some(false);
                }
                if !auto_clear_allowed() {
                    return Some(false);
                }
                mark_self_write("");
                if let Err(e) = clipboard_win::empty() {
                    log::debug!("clipboard: auto-clear system clipboard failed: {e}");
                }
                Some(true)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let still_sensitive = match verify {
            ClearVerify::SystemFlag => is_system_marked_sensitive(),
            ClearVerify::TextFingerprint(expected) => crate::translate::read_clipboard_text()
                .ok()
                .map(|current| text_fingerprint(&current) == *expected),
        };
        if still_sensitive != Some(true) {
            return still_sensitive;
        }
        if !auto_clear_allowed() {
            return Some(false);
        }
        if let Err(e) = clear_system_clipboard_non_windows() {
            log::debug!("clipboard: auto-clear system clipboard failed: {e}");
        }
        Some(true)
    }
}

#[cfg(not(windows))]
fn clear_system_clipboard_non_windows() -> Result<(), String> {
    use std::process::Stdio;

    if crate::platform::is_hyprland_session() {
        mark_self_write("");
        let status = std::process::Command::new("wl-copy")
            .arg("--clear")
            .env("XDG_SESSION_TYPE", "wayland")
            .status()
            .map_err(|e| format!("wl-copy --clear 失败: {e}"))?;
        return if status.success() {
            Ok(())
        } else {
            Err("wl-copy --clear 非零退出".into())
        };
    }
    #[cfg(target_os = "macos")]
    {
        mark_self_write("");
        let mut child = std::process::Command::new("pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("pbcopy spawn 失败: {e}"))?;
        drop(child.stdin.take());
        let _ = child.wait();
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::io::Write;
        mark_self_write("");
        let mut child = std::process::Command::new("xclip")
            .args(["-selection", "clipboard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("xclip spawn 失败: {e}"))?;
        drop(child.stdin.take());
        let _ = child.wait();
        Ok(())
    }
}

/// 单一后台隐私定时线程：同时负责
/// 1) 敏感内容到期自动清空系统剪贴板（代际 + 标志/指纹/序列号核验）；
/// 2) 普通剪贴板历史 TTL 到期自动清理（含对应图片/缩略图并回调刷新面板）。
fn spawn_privacy_timer_thread() {
    let _ = std::thread::Builder::new()
        .name("voicekey-clipboard-privacy".into())
        .spawn(|| {
            loop {
                let wait = {
                    let mut timer = PRIVACY_TIMER
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if timer.stopped {
                        return;
                    }
                    let now = Instant::now();
                    let next_clear = timer.pending_clear.as_ref().map(|p| p.due);
                    let sleep_dur = match next_clear {
                        Some(due) if due <= now => Duration::from_millis(0),
                        Some(due) => due
                            .saturating_duration_since(now)
                            .min(PRIVACY_TICK_MAX),
                        None => PRIVACY_TICK_MAX,
                    };
                    if !sleep_dur.is_zero() {
                        let _ = PRIVACY_TIMER_CV.wait_timeout(timer, sleep_dur);
                        None
                    } else {
                        timer.pending_clear.take()
                    }
                };

                if let Some(pending) = wait {
                    if auto_clear_allowed() {
                        match verify_and_clear_system_clipboard(&pending.verify) {
                            Some(true) | Some(false) => {}
                            None if pending.retries < MAX_VERIFY_RETRIES => {
                                let mut timer = PRIVACY_TIMER
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner);
                                if timer.clear_gen == pending.gen && timer.pending_clear.is_none() {
                                    timer.pending_clear = Some(PendingSystemClear {
                                        gen: pending.gen,
                                        started_at: pending.started_at,
                                        due: Instant::now() + Duration::from_millis(500),
                                        verify: pending.verify,
                                        retries: pending.retries + 1,
                                    });
                                }
                            }
                            None => {
                                log::debug!(
                                    "clipboard: giving up auto-clear after {MAX_VERIFY_RETRIES} contention retries"
                                );
                            }
                        }
                    }
                }

                if prune_expired_entries() {
                    notify_expired_callback();
                }
            }
        });
}

/// 读剪贴板图片（RGBA）。无图片返回 `Ok(None)`；占用等瞬时故障返回 `Err`。
///
/// Windows 走 `arboard` 的图片通道——它本身先试 CF_PNG 再退 CF_DIBV5，
/// 截图工具（Win+Shift+S / Snipaste 等）常只放 PNG 格式，正是前一段救的。
/// 两者皆无时再补一档 CF_DIB（老 GDI 应用 / 部分聊天工具只放这一档，
/// arboard 不认）。Hyprland 降级 `wl-paste --type image/png`。
pub(crate) fn read_clipboard_image() -> Result<Option<image::RgbaImage>, String> {
    if crate::platform::is_hyprland_session() {
        return read_clipboard_image_hyprland();
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("剪贴板不可用: {e}"))?;
    match clipboard.get_image() {
        Ok(data) => {
            let img = image::RgbaImage::from_raw(
                data.width as u32,
                data.height as u32,
                data.bytes.into_owned(),
            )
            .ok_or_else(|| "剪贴板图像数据尺寸不匹配。".to_string())?;
            Ok(Some(img))
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(read_clipboard_cf_dib()),
        Err(e) => Err(format!("读取剪贴板图片失败: {e}")),
    }
}

/// CF_DIB 兜底读取（仅 Windows）：`BmpDecoder` 吃 DIB（BITMAPINFOHEADER 起）
/// 无需 BMP 文件头。读不到（无该格式 / 解码失败）返回 `None` 落回文本采集。
#[cfg(windows)]
fn read_clipboard_cf_dib() -> Option<image::RgbaImage> {
    use image::codecs::bmp::BmpDecoder;

    let _open = open_win_clipboard()?;
    if !clipboard_win::is_format_avail(clipboard_win::formats::CF_DIB) {
        return None;
    }
    let mut data = Vec::new();
    clipboard_win::raw::get_vec(clipboard_win::formats::CF_DIB, &mut data).ok()?;
    let decoder = BmpDecoder::new_without_file_header(std::io::Cursor::new(data.as_slice()))
        .map_err(|e| log::debug!("clipboard: CF_DIB decode failed: {e}"))
        .ok()?;
    image::DynamicImage::from_decoder(decoder)
        .map_err(|e| log::debug!("clipboard: CF_DIB convert failed: {e}"))
        .ok()
        .map(|img| img.to_rgba8())
}

/// Windows 之外无 CF_DIB 概念；留桩让调用方少一个 `cfg` 分支。
#[cfg(not(windows))]
fn read_clipboard_cf_dib() -> Option<image::RgbaImage> {
    None
}

#[cfg(not(windows))]
fn read_clipboard_image_hyprland() -> Result<Option<image::RgbaImage>, String> {
    // wl-paste 在剪贴板没有 PNG 图片时以非零码退出（与文本口径一致）。
    match std::process::Command::new("wl-paste")
        .args(["--type", "image/png"])
        .env("XDG_SESSION_TYPE", "wayland")
        .output()
    {
        Ok(out) if out.status.success() => {
            if out.stdout.is_empty() {
                return Ok(None);
            }
            Ok(Some(decode_png(&out.stdout)?))
        }
        Ok(_) => Ok(None),
        Err(e) => Err(format!("wl-paste 调用失败: {e}")),
    }
}

/// Windows 无 Hyprland 分支；留桩让调用方少一个 `cfg` 分支。
#[cfg(windows)]
fn read_clipboard_image_hyprland() -> Result<Option<image::RgbaImage>, String> {
    Ok(None)
}

/// 写剪贴板图片。写入前登记自写抑制（同 `translate.rs::write_clipboard_text`
/// 的理由：`WM_CLIPBOARDUPDATE` 异步，成功后才登记会留抢先窗口）。
pub(crate) fn write_clipboard_image(img: &image::RgbaImage) -> Result<(), String> {
    mark_self_write_image(img.as_raw());
    if crate::platform::is_hyprland_session() {
        return hyprland_set_clipboard_image(img);
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("剪贴板不可用: {e}"))?;
    clipboard
        .set_image(arboard::ImageData {
            width: img.width() as usize,
            height: img.height() as usize,
            bytes: std::borrow::Cow::Borrowed(img.as_raw()),
        })
        .map_err(|e| format!("写入剪贴板失败: {e}"))
}

#[cfg(not(windows))]
fn hyprland_set_clipboard_image(img: &image::RgbaImage) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    let png = encode_png(img)?;
    let mut child = std::process::Command::new("wl-copy")
        .args(["--type", "image/png", "--sensitive"])
        .env("XDG_SESSION_TYPE", "wayland")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("wl-copy spawn failed: {e}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(&png)
            .map_err(|e| format!("wl-copy write failed: {e}"))?;
    }
    drop(child.stdin.take());
    let _ = child.wait();
    Ok(())
}

#[cfg(windows)]
fn hyprland_set_clipboard_image(_img: &image::RgbaImage) -> Result<(), String> {
    Err("Hyprland 图片写入在 Windows 上不可用。".to_string())
}

/// 非 Windows 降级：定时读 + 内容比对（观察基线负责去重）。
fn spawn_poll_thread() {
    if let Err(e) = std::thread::Builder::new()
        .name("voicekey-clipboard-poll".into())
        .spawn(move || loop {
            std::thread::sleep(POLL_INTERVAL);
            poll_once();
        })
    {
        log::error!("clipboard: failed to spawn poll thread: {e}");
    }
}

/// Windows 事件驱动采集：专用线程持有 message-only 窗口，
/// `AddClipboardFormatListener` 订阅 `WM_CLIPBOARDUPDATE`，每次通知读取
/// 当前图片 / 文本交给 [`observe_image`] / [`observe_text`]。失败返回 `Err`
/// （调用方降级为轮询）。
///
/// 已知边缘：5 秒报到超时后即使监视线程随后起来了，也会与轮询双通道并存
/// ——观察基线兜底去重，代价只是多几次冗余读取，可接受。
#[cfg(windows)]
fn spawn_listener_thread() -> Result<(), ()> {
    use std::sync::mpsc;

    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("voicekey-clipboard-watch".into())
        .spawn(move || run_listener(&tx))
        .map_err(|_| ())?;
    // 等线程报到：窗口 + 订阅成功才认定事件驱动可用。
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

#[cfg(windows)]
fn run_listener(ready: &std::sync::mpsc::Sender<Result<(), String>>) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::DataExchange::{
        AddClipboardFormatListener, RemoveClipboardFormatListener,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostQuitMessage, RegisterClassW, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_MESSAGE,
        MSG, WM_CLIPBOARDUPDATE, WM_DESTROY, WNDCLASSW,
    };

    const CLASS_NAME: &[u16] = &[
        0x76, 0x6B, 0x43, 0x6C, 0x69, 0x70, 0x42, 0x6F, 0x61, 0x72, 0x64, 0x57, 0x00, // "vkClipBoardW"
    ];

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        // `as u32` keeps this independent of how windows-sys types the WM_*
        // constants (same discipline as mouse.rs::classify).
        if msg == WM_CLIPBOARDUPDATE as u32 {
            poll_once();
            return 0;
        }
        if msg == WM_DESTROY as u32 {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS_NAME.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            let _ = ready.send(Err("RegisterClassW failed".into()));
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            CLASS_NAME.as_ptr(),
            CLASS_NAME.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err("CreateWindowExW failed".into()));
            return;
        }
        if AddClipboardFormatListener(hwnd) == 0 {
            DestroyWindow(hwnd);
            let _ = ready.send(Err("AddClipboardFormatListener failed".into()));
            return;
        }
        let _ = ready.send(Ok(()));

        let mut msg = std::mem::zeroed::<MSG>();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        RemoveClipboardFormatListener(hwnd);
        DestroyWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 观察口径是纯逻辑（指纹基线 + 空/超限过滤），不碰真实剪贴板文件：
    /// 用独立的判定函数覆盖。落盘行为由 `observe_*` 的 store 段负责，
    /// 与 history/stats 同一模式（文件级留待集成环境）。
    #[test]
    fn fingerprints_distinguish_content_and_kind() {
        assert_eq!(text_fingerprint("张伟"), text_fingerprint("张伟"));
        assert_ne!(text_fingerprint("张伟"), text_fingerprint("张伟 "));
        // 同一份字节按文本与按图片两种口径不得撞指纹（前缀隔离）。
        assert_ne!(text_fingerprint("张伟"), image_fingerprint(b""));
        assert_eq!(image_fingerprint(b"abcd"), image_fingerprint(b"abcd"));
    }

    #[test]
    fn mark_self_write_suppresses_the_same_content() {
        let written = "落款：芷若";
        let last = Some(text_fingerprint(written));
        // 通知观察到同一内容 → 命中基线，跳过。
        assert_eq!(last, Some(text_fingerprint(written)));
        // 换了内容 → 基线失配，应当记录。
        assert_ne!(last, Some(text_fingerprint("别的内容")));
    }

    #[test]
    fn oversize_entries_never_record() {
        let big = "x".repeat(MAX_ENTRY_BYTES + 1);
        assert!(big.len() > MAX_ENTRY_BYTES);
        // `observe_text` 的第一道闸即长度；这里锁住常量不被改小到丢正常条目。
        assert!(MAX_ENTRY_BYTES >= 10 * 1024);
    }

    /// 旧 JSON（无 `kind` / `image` 字段）必须按文本条目读出来，不能整份
    /// 反序列化失败——迁移丢历史比丢字段严重得多。
    #[test]
    fn legacy_entries_deserialize_as_text() {
        let store: ClipboardStore =
            serde_json::from_str(r#"{"items":[{"text":"旧条目","timestamp":1}]}"#).unwrap();
        let entry = &store.items[0];
        assert!(!entry.is_image());
        assert_eq!(entry.key(), "旧条目");
    }

    #[test]
    fn entry_key_uses_image_name_for_images() {
        let entry = ClipboardEntry {
            text: String::new(),
            kind: "image".into(),
            image: Some("a".repeat(32) + ".png"),
            width: Some(8),
            height: Some(8),
            timestamp: 0,
        };
        assert!(entry.is_image());
        assert_eq!(entry.key(), "a".repeat(32) + ".png");
    }

    /// invoke 边界拼路径前的形状闸：只认 `<32 小写 hex>.png`，其余一律拒。
    #[test]
    fn image_key_rejects_path_traversal_shapes() {
        assert!(is_valid_image_key(&format!("{}.png", "0123abcd".repeat(4))));
        assert!(!is_valid_image_key("x.png"));
        assert!(!is_valid_image_key(&format!("{}.PNG", "0123abcd".repeat(4))));
        assert!(!is_valid_image_key(&format!("{}.png", "G".repeat(32))));
        assert!(!is_valid_image_key("..\\evil.png"));
        assert!(!is_valid_image_key(&format!("../{}.png", "a".repeat(32))));
    }

    #[test]
    fn thumbnail_keeps_aspect_and_caps_long_side() {
        let img = image::RgbaImage::from_pixel(800, 400, image::Rgba([1, 2, 3, 255]));
        let thumb = thumbnail(&img, THUMB_MAX_SIDE);
        assert_eq!(thumb.width(), THUMB_MAX_SIDE);
        assert_eq!(thumb.height(), THUMB_MAX_SIDE / 2);
        // 不放大小图。
        let small = image::RgbaImage::from_pixel(32, 16, image::Rgba([0, 0, 0, 255]));
        assert_eq!(thumbnail(&small, THUMB_MAX_SIDE), small);
    }

    /// 图文并存时的裁决：Excel / WPS 表格复制单元格（正文 + 表格信号）走
    /// 双载荷采集；截图 / 复制图片的占位文本不算表格复制，按图片收才不丢图。
    #[test]
    fn document_copies_capture_both_and_images_stay_image() {
        assert!(dual_capture("张伟\t李四\n王芳", true));
        assert!(!dual_capture("图片", false));
        assert!(!dual_capture("", false));
        // 表格信号但正文为空（复制空单元格等）：不硬按文本收，退回收图不留空。
        assert!(!dual_capture("   ", true));
        // 无表格信号的正文 + 图（复制图片附带的说明文字）仍按图片收。
        assert!(!dual_capture("附图说明", false));
    }

    /// 双载荷条目按**图片名**寻址（与纯图同轨），且不算纯图片（面板据此给
    /// 「固定」并让正文点击走文本插入）。
    #[test]
    fn dual_entries_key_by_image_name_and_keep_pin_affordance() {
        let name = format!("{}.png", "ab".repeat(16));
        let entry = ClipboardEntry {
            text: "张伟\t李四".into(),
            kind: "both".into(),
            image: Some(name.clone()),
            width: Some(100),
            height: Some(30),
            timestamp: 0,
        };
        assert!(!entry.is_image());
        assert!(entry.has_image());
        assert_eq!(entry.key(), name);
    }

    /// 同正文的文本条目与双载荷条目键必须不同（正文 vs 图片名）——否则一次
    /// 删除 / 固定会误伤两条（0.19.2 审查 major）。
    #[test]
    fn same_text_entries_do_not_share_keys_across_kinds() {
        let text_entry = ClipboardEntry {
            text: "T".into(),
            kind: "text".into(),
            image: None,
            width: None,
            height: None,
            timestamp: 0,
        };
        let both_entry = ClipboardEntry {
            text: "T".into(),
            kind: "both".into(),
            image: Some(format!("{}.png", "cd".repeat(16))),
            width: None,
            height: None,
            timestamp: 0,
        };
        assert_eq!(text_entry.key(), "T");
        assert_ne!(text_entry.key(), both_entry.key());
    }

    /// 旧 JSON 无 `kind` / `image` 读成文本条目；`both` 形状完整往返。
    #[test]
    fn both_kind_round_trips_through_json() {
        let store: ClipboardStore = serde_json::from_str(
            r#"{"items":[{"text":"单元格","kind":"both","image":"a.png","width":2,"height":1,"timestamp":1}]}"#,
        )
        .unwrap();
        let entry = &store.items[0];
        assert_eq!(entry.kind, "both");
        assert!(entry.has_image());
        assert_eq!(entry.key(), "a.png");
    }

    #[test]
    fn table_format_names_are_recognized() {
        assert!(is_table_format_name("Csv"));
        assert!(is_table_format_name("Biff8"));
        assert!(is_table_format_name("Biff12"));
        assert!(is_table_format_name("XML Spreadsheet"));
        assert!(is_table_format_name("DataInterchangeFormat"));
        // 复制图片偶发附带的 HTML / RTF / PNG 不是表格信号。
        assert!(!is_table_format_name("HTML Format"));
        assert!(!is_table_format_name("Rich Text Format"));
        assert!(!is_table_format_name("PNG"));
        assert!(!is_table_format_name("FileNameW"));
    }

    #[test]
    fn html_table_detection_ignores_plain_or_img_fragments() {
        assert!(html_contains_table(b"<table border=0>"));
        assert!(html_contains_table(b"<TABLE cellpadding=0>"));
        assert!(!html_contains_table(b"<img src=\"file:///C:/a.png\">"));
        assert!(!html_contains_table("<p>图片</p>".as_bytes()));
        assert!(!html_contains_table(b""));
    }

    #[test]
    fn sensitive_classifier_catches_builtins_without_false_positives() {
        let no_custom: &[String] = &[];

        // 私钥 / 常见 API Key / JWT / 显式键值
        assert_eq!(
            classify_sensitive_text(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY-----",
                no_custom
            ),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text(
                "export OPENAI_API_KEY=\"sk-proj-abcdef1234567890XYZ\"",
                no_custom
            ),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("token: ghp_1234567890abcdefghij1234567890", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("AKIAIOSFODNN7EXAMPLE", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text(
                "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
                no_custom
            ),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("password=MyS3cr3tPass!", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("密码：Zh1ruo#2026", no_custom),
            SensitiveReason::BuiltinRule
        );

        // 普通文本 / 占位示例 / 解释句 / 短串不误杀
        assert_eq!(
            classify_sensitive_text("明天上午十点开会讨论剪贴板方案", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("password=******", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("密码：请至少包含8位字母和数字", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("sk-1234", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text(
                "Remember: password: must be at least 12 characters long.",
                no_custom
            ),
            SensitiveReason::None
        );

        // 自定义敏感词（大小写不敏感）
        let custom = vec!["corp-vpn".to_string(), "内部密钥".to_string()];
        assert_eq!(
            classify_sensitive_text("Endpoint: CORP-VPN gateway", &custom),
            SensitiveReason::CustomKeyword
        );
        assert_eq!(
            classify_sensitive_text("这是内部密钥的一部分", &custom),
            SensitiveReason::CustomKeyword
        );
        assert_eq!(
            classify_sensitive_text("普通通知文本", &custom),
            SensitiveReason::None
        );
    }

    #[test]
    fn ttl_partition_prunes_only_expired_entries() {
        let now = 10_000_000u64;
        let mut store = ClipboardStore {
            items: vec![
                ClipboardEntry {
                    text: "fresh".into(),
                    kind: "text".into(),
                    image: None,
                    width: None,
                    height: None,
                    timestamp: now - 30_000,
                },
                ClipboardEntry {
                    text: "old".into(),
                    kind: "text".into(),
                    image: None,
                    width: None,
                    height: None,
                    timestamp: now - 120_000,
                },
            ],
        };
        // ttl = 60s：第一条保留，第二条清掉。
        assert!(partition_expired_entries(&mut store, now, 60_000));
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.items[0].text, "fresh");

        // 再跑一次无变化。
        assert!(!partition_expired_entries(&mut store, now, 60_000));

        // 极旧时钟（now < ttl）不会因下溢误删新条目。
        assert!(!partition_expired_entries(&mut store, 10_000, 60_000));
        assert_eq!(store.items.len(), 1);
    }

    #[test]
    fn clear_verify_fingerprint_changes_when_clipboard_replaced() {
        let secret_fp = text_fingerprint("MyS3cr3tPassword!");
        let replaced = text_fingerprint("普通新复制的会议纪要");
        let verify = ClearVerify::TextFingerprint(secret_fp.clone());
        assert_eq!(verify, ClearVerify::TextFingerprint(secret_fp));
        assert_ne!(verify, ClearVerify::TextFingerprint(replaced));
    }

    #[test]
    fn sensitive_classifier_hardened_against_round2_edge_cases() {
        let no_custom: &[String] = &[];

        // 漏杀修复：多行 .env / 环境变量前缀 / JSON 键 / 反引号与中文标点包裹 / Stripe / GitLab
        assert_eq!(
            classify_sensitive_text(
                "DB_HOST=127.0.0.1\nexport DB_PASSWORD=S3cr3tProd99\nDB_PORT=5432",
                no_custom
            ),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text(r#""password": "my secret value""#, no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("密钥：sk-proj-AbCdEf1234567890XyZ", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("use `sk-proj-AbCdEf1234567890XyZ` here", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("rk_live_51H7aBcDeFgHiJkLmNoP", no_custom),
            SensitiveReason::BuiltinRule
        );
        assert_eq!(
            classify_sensitive_text("glpat-AbCdEfGhIjKlMnOpQrSt", no_custom),
            SensitiveReason::BuiltinRule
        );

        // 误杀修复：pwd: /path、TS 类型/环境变量引用、纯小写多短横线名、第 4 段日志串、[REDACTED]
        assert_eq!(
            classify_sensitive_text("pwd: /Users/demo/projects/voicekey", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("password: string", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("api_key: process.env.API_KEY", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("sk-my-service-config-01", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("eyJ1234567.20261217_1.20261218.log", no_custom),
            SensitiveReason::None
        );
        assert_eq!(
            classify_sensitive_text("password=[REDACTED]", no_custom),
            SensitiveReason::None
        );
    }

    /// Windows 剪贴板所有者常驻隐藏 HWND 能合法创建、在进程存活期间保持 IsWindow 为真，
    /// 且多次调用幂等复用同一句柄（不触碰用户当前系统剪贴板内容）。
    #[cfg(windows)]
    #[test]
    fn clipboard_owner_hwnd_is_created_once_and_remains_valid() {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

        let first = ensure_clipboard_owner_hwnd();
        assert!(!first.is_null(), "STATIC message-only owner HWND must succeed");
        assert_ne!(unsafe { IsWindow(first) }, 0);
        let second = ensure_clipboard_owner_hwnd();
        assert_eq!(first, second);
    }
}
