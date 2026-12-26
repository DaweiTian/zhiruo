use crate::asr;
use crate::audio::{
    now_ms, session_time_limit_reached, AudioChunkPayload, SessionStatus, StreamingAudioEndPayload,
    StreamingAudioFramePayload, SESSION_MAX_DURATION_SECONDS,
};
use crate::config::{AppConfig, StorageRoot};
use crate::filler;
use crate::history::HistoryManager;
use crate::hotkey;
use crate::inject;
use crate::llm;
use crate::platform;
use crate::state::AppState;
use crate::stats::{StatsManager, StatsStore};
use crate::updater;
use crate::updater::UpdateInfo;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Monitor, PhysicalPosition, State,
    WebviewWindow,
};

fn only_main_window(window: &WebviewWindow, action: &str) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(format!(
            "{action} is only available from the settings window"
        ))
    }
}

fn cloud_asr_credentials(config: &AppConfig) -> (String, String, String, asr::CloudDialect) {
    // Dedicated cloud ASR credentials win; fall back to the shared MiMo LLM
    // connection (kept so pre-0.5.12 MiMo configs keep working with no migration).
    let key = if !config.asr.cloud_api_key.trim().is_empty() {
        config.asr.cloud_api_key.clone()
    } else if !config.llm_refine.mimo.api_key.trim().is_empty() {
        config.llm_refine.mimo.api_key.clone()
    } else {
        config.llm_refine.api_key.clone()
    };
    let base = if !config.asr.cloud_endpoint.trim().is_empty() {
        config.asr.cloud_endpoint.clone()
    } else if !config.llm_refine.mimo.endpoint.trim().is_empty() {
        config.llm_refine.mimo.endpoint.clone()
    } else {
        "https://api.xiaomimimo.com/v1".into()
    };
    let model = if config.asr.cloud_model.trim().is_empty() {
        // Keep MiMo's default for the MiMo (or unset) preset so pre-0.5.12
        // configs are unchanged; other providers must supply their own model id.
        if config.asr.cloud_preset.is_empty() || config.asr.cloud_preset == "mimo" {
            "mimo-v2.5-asr".into()
        } else {
            String::new()
        }
    } else {
        config.asr.cloud_model.clone()
    };
    let dialect = asr::CloudDialect::from_config(&config.asr.cloud_dialect);
    (key, base, model, dialect)
}

/// Gap between the HUD's bottom edge and the bottom of the work area
/// (i.e. above the taskbar), in logical pixels.
const OVERLAY_BOTTOM_MARGIN: f64 = 48.0;

/// Gap between the HUD window frame and the work-area edge it snaps to in the
/// legacy window-frame snap (renderer reports no capsule size), in physical
/// pixels (the contract unit for drag positions).
const OVERLAY_EDGE_GAP: f64 = 10.0;

/// Magnetic edge-snap threshold (`set_overlay_position`, physical px): a
/// dropped capsule snaps to a work-area edge when its *visible* edge is within
/// this distance of it **or has already crossed it**. The distance is signed
/// (see [`snap_overlay_position`]): positive = gap inside the work area, zero =
/// touching, negative = the capsule sticks out past the edge. Every negative
/// value qualifies however deep the overflow — 0.5.7 regression fix: dragging
/// the capsule *past* the edge ("拖过头") is a stronger edge signal than a
/// touch and must dock, not get rejected by a `0..=48` window. Only a drop
/// still clear of every edge by more than the threshold is respected as-is
/// (clamped into the work area) instead of flying to the nearest edge. Only
/// the capsule-frame snap uses the threshold; the legacy window-frame fallback
/// snaps unconditionally, exactly like pre-capsule builds.
const OVERLAY_SNAP_THRESHOLD: f64 = 48.0;

/// Fallback HUD size (logical px) when the window reports no size.
/// Keep in sync with the `overlay` entry in `tauri.conf.json`.
const OVERLAY_FALLBACK_SIZE: (f64, f64) = (280.0, 64.0);

/// Bounds for `set_overlay_size` (logical px). Clamped so a buggy or hostile
/// renderer value can never produce a tiny unusable or huge invisible capsule.
const OVERLAY_MIN_SIZE: (u32, u32) = (40, 32); // (width, height)
const OVERLAY_MAX_SIZE: (u32, u32) = (400, 120);

/// Work area (physical px) of `monitor`: origin + size, excluding the
/// taskbar / dock whenever the platform reports one.
fn monitor_work_area(monitor: &Monitor) -> (f64, f64, f64, f64) {
    let work = monitor.work_area();
    if work.size.width > 0 && work.size.height > 0 {
        (
            work.position.x as f64,
            work.position.y as f64,
            work.size.width as f64,
            work.size.height as f64,
        )
    } else {
        let position = monitor.position();
        let size = monitor.size();
        (
            position.x as f64,
            position.y as f64,
            size.width as f64,
            size.height as f64,
        )
    }
}

/// Geometry snapshot for placing the HUD on the monitor that owns a physical
/// desktop point. All values are physical (device) pixels taken from the *same*
/// monitor, so the math is multi-monitor and DPI safe.
///
/// `pub(crate)`: `hub::open_hub` reuses [`OverlayFrame::resolve`] /
/// [`OverlayFrame::clamp_window`] to keep the hub window inside the same work
/// area while its ring stays anchored on the capsule.
pub(crate) struct OverlayFrame {
    area_x: f64,
    area_y: f64,
    area_w: f64,
    area_h: f64,
    /// Physical px, see [`OverlayFrame::resolve`].
    pub(crate) window_w: f64,
    /// Physical px, see [`OverlayFrame::resolve`].
    pub(crate) window_h: f64,
    monitor_scale: f64,
    /// The owning window's own scale: physical px / this = webview CSS px.
    pub(crate) window_scale: f64,
}

impl OverlayFrame {
    /// Resolve the work area and window size on the monitor containing
    /// `(x, y)` (falling back to the window's current monitor, then the
    /// primary monitor). `None` when the platform reports no monitor at all.
    pub(crate) fn resolve<R: tauri::Runtime>(
        app: &AppHandle<R>,
        win: &WebviewWindow<R>,
        x: f64,
        y: f64,
    ) -> Option<Self> {
        // `monitor_from_point` / monitor rects are both physical (device)
        // pixels on the desktop virtual screen, so they compare directly.
        let monitor = app
            .monitor_from_point(x, y)
            .ok()
            .flatten()
            .or_else(|| win.current_monitor().ok().flatten())
            .or_else(|| app.primary_monitor().ok().flatten())?;
        let monitor_scale = monitor.scale_factor();
        // The window is configured in logical pixels, so its logical size stays
        // constant; convert it to the physical size it has on `monitor`.
        let window_scale = {
            let raw = win.scale_factor().unwrap_or(monitor_scale);
            if raw.is_finite() && raw > 0.0 {
                raw
            } else if monitor_scale.is_finite() && monitor_scale > 0.0 {
                monitor_scale
            } else {
                1.0
            }
        };
        let (logical_w, logical_h) = win
            .inner_size()
            .map(|size| {
                (
                    size.width as f64 / window_scale,
                    size.height as f64 / window_scale,
                )
            })
            .unwrap_or(OVERLAY_FALLBACK_SIZE);
        let (area_x, area_y, area_w, area_h) = monitor_work_area(&monitor);
        Some(Self {
            area_x,
            area_y,
            area_w,
            area_h,
            window_w: logical_w * monitor_scale,
            window_h: logical_h * monitor_scale,
            monitor_scale,
            window_scale,
        })
    }

    /// Clamp a physical position so the capsule's **center line** stays inside
    /// the work area. The capsule is centered in the fixed-size window, so its
    /// center line *is* the window's center line — no capsule size needed.
    ///
    /// This is the clamp for edge-snapped positions and for every show /
    /// re-anchor path: a center exactly ON the work-area edge is legal — that
    /// is the half-hidden drawer dock (half the capsule embedded in the screen
    /// edge) — so re-clamping never pulls a docked position back, while a
    /// wayward center (monitor layout changed) is pulled to the nearest legal
    /// point and the capsule can never be fully hidden.
    fn clamp_center(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x.clamp(
                self.area_x - self.window_w / 2.0,
                self.area_x + self.area_w - self.window_w / 2.0,
            ),
            y.clamp(
                self.area_y - self.window_h / 2.0,
                self.area_y + self.area_h - self.window_h / 2.0,
            ),
        )
    }

    /// Widest logical width the window may grow to while its left edge stays at
    /// physical `x` (work-area right edge minus `x`, in this window's CSS px).
    /// The picker's drag-to-resize uses this instead of poking at the private
    /// area fields.
    pub(crate) fn max_width_keeping_left(&self, x: f64) -> f64 {
        (self.area_x + self.area_w - x) / self.window_scale
    }

    /// Legacy clamp (pre-capsule window-frame snapping and the bottom-center
    /// default): keep the whole window inside the work area, so the default /
    /// reset placement is always fully visible. An oversized window degrades
    /// to anchored at the area origin.
    pub(crate) fn clamp_window(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x.clamp(
                self.area_x,
                (self.area_x + self.area_w - self.window_w).max(self.area_x),
            ),
            y.clamp(
                self.area_y,
                (self.area_y + self.area_h - self.window_h).max(self.area_y),
            ),
        )
    }

    /// Move the HUD to a physical desktop position.
    ///
    /// `set_position` converts logical to physical with the window's *current*
    /// scale factor (tao `set_outer_position`), so hand it logical coordinates
    /// derived from that same scale and the window lands exactly on (x, y).
    ///
    /// Skipped when the window is already there (sub-pixel slack: the
    /// logical round-trip can round by <1 physical px). A same-position
    /// `set_position` is visually a no-op but still enters the platform window
    /// proc, and `start_session_internal` funnels every session start through
    /// here while a pointer gesture may still be live (PTT hold / latch tap) —
    /// 0.5.3 taught that any geometry call during a gesture is a theoretical
    /// pointercancel insertion point, so it must not fire needlessly.
    fn apply<R: tauri::Runtime>(&self, win: &WebviewWindow<R>, x: f64, y: f64) {
        if let Ok(pos) = win.outer_position() {
            if (pos.x as f64 - x).abs() < 1.0 && (pos.y as f64 - y).abs() < 1.0 {
                return;
            }
        }
        let _ = win.set_position(LogicalPosition::new(
            x / self.window_scale,
            y / self.window_scale,
        ));
        // The capsule just moved under a possibly stationary cursor (double-click
        // reset, drag-end snap, show): "is the cursor over the visible capsule"
        // changed without a single mouse message, so re-run the hover-passthrough
        // decision once here. This is the single funnel for every Rust-side
        // window move; renderer-side drag moves (`setPosition` from the drag
        // loop) are covered by the gesture grab instead. The hit rect itself is
        // window-relative, so a move cannot stale it.
        if let Some(kind) = crate::mouse::CapsuleKind::from_label(win.label()) {
            crate::mouse::refresh_capsule_hover(kind);
        }
    }
}

/// Pure bottom-center placement inside a work area (all physical px): the
/// window's horizontal center on the area's center, its bottom edge
/// [`OVERLAY_BOTTOM_MARGIN`]-scaled above the area's bottom. The margin is
/// handed in pre-scaled so the function stays free of monitor context.
///
/// Shared by the overlay's default / reset placement
/// ([`position_overlay_bottom_center`]) and the session capsule's per-start
/// placement ([`position_session_bottom_center`]): both stand for "the fixed
/// bottom-center capsule spot" — keep them in step.
fn bottom_center_in(area: (f64, f64, f64, f64), window: (f64, f64), margin: f64) -> (f64, f64) {
    let (area_x, area_y, area_w, area_h) = area;
    // Horizontal: work-area center.
    let x = area_x + (area_w - window.0) / 2.0;
    // Vertical: `margin` above the work-area bottom (taskbar).
    let y = area_y + area_h - window.1 - margin;
    (x, y)
}

/// Place the HUD horizontally centered on the monitor that contains the
/// cursor, near the bottom of that monitor's work area, above the taskbar.
/// All values are physical desktop pixels, taken from the same monitor, so
/// the math is multi-monitor and DPI safe.
fn position_overlay_bottom_center<R: tauri::Runtime>(app: &AppHandle<R>, win: &WebviewWindow<R>) {
    // The cursor only selects the target monitor; the HUD itself no longer
    // follows it.
    let Ok(cursor) = app.cursor_position() else {
        return;
    };
    let Some(frame) = OverlayFrame::resolve(app, win, cursor.x, cursor.y) else {
        return;
    };
    let margin = OVERLAY_BOTTOM_MARGIN * frame.monitor_scale;

    let (x, y) = bottom_center_in(
        (frame.area_x, frame.area_y, frame.area_w, frame.area_h),
        (frame.window_w, frame.window_h),
        margin,
    );

    // The default / reset placement is always fully visible (double-click
    // reset lands here, never through the snap path).
    let (x, y) = frame.clamp_window(x, y);
    frame.apply(win, x, y);
}

/// Place the session capsule at the fixed bottom-center spot of the monitor
/// that contains the cursor **at session start** (multi-monitor: the cursor's
/// monitor at that instant decides where the capsule stands). Unlike the
/// overlay, the session window has no persisted position and is never dragged:
/// it is positioned once per show and hidden again at the end of the session.
///
/// INVARIANT: this only ever touches the *session* window's geometry — the
/// overlay window (possibly mid-gesture under the user's finger) is never
/// repositioned or resized by a session start.
fn position_session_bottom_center<R: tauri::Runtime>(app: &AppHandle<R>, win: &WebviewWindow<R>) {
    let Ok(cursor) = app.cursor_position() else {
        return;
    };
    let Some(frame) = OverlayFrame::resolve(app, win, cursor.x, cursor.y) else {
        return;
    };
    let margin = OVERLAY_BOTTOM_MARGIN * frame.monitor_scale;
    let (x, y) = bottom_center_in(
        (frame.area_x, frame.area_y, frame.area_w, frame.area_h),
        (frame.window_w, frame.window_h),
        margin,
    );
    let (x, y) = frame.clamp_window(x, y);
    frame.apply(win, x, y);
}

/// Place the HUD at its persisted drag position. The position is re-clamped
/// into the work area of the monitor that owns it (monitor layouts change; the
/// capsule must never end up fully hidden) but never re-snapped or re-centered:
/// this is what keeps "drag away, then resize / show" from springing back to
/// the bottom-center default. The clamp is [`OverlayFrame::clamp_center`], so
/// a half-hidden drawer dock (capsule center line on the work-area edge)
/// survives re-clamping unchanged.
fn position_overlay_persisted<R: tauri::Runtime>(
    app: &AppHandle<R>,
    win: &WebviewWindow<R>,
    x: f64,
    y: f64,
) {
    let Some(frame) = OverlayFrame::resolve(app, win, x, y) else {
        return;
    };
    let (x, y) = frame.clamp_center(x, y);
    frame.apply(win, x, y);
}

/// Place the HUD overlay: the persisted drag position when one is stored,
/// otherwise the bottom-center default. Used by every show / resize path.
fn position_overlay<R: tauri::Runtime>(app: &AppHandle<R>, win: &WebviewWindow<R>) {
    let persisted = app
        .try_state::<AppState>()
        .map(|s| s.config.load().app.overlay_position)
        .flatten();
    match persisted {
        Some(pos) => position_overlay_persisted(app, win, pos.x, pos.y),
        None => position_overlay_bottom_center(app, win),
    }
}

/// Extract the renderer-reported capsule size (**logical** px, measured from
/// the DOM as `offsetWidth` / `offsetHeight`) from the optional `capsule`
/// invoke argument. Anything malformed (missing keys, non-numeric, non-finite)
/// is ignored so the caller falls back to the legacy window-frame snap — a
/// hostile renderer can never panic or hijack the geometry.
fn capsule_dims(capsule: &Option<serde_json::Value>) -> Option<(f64, f64)> {
    let obj = capsule.as_ref()?.as_object()?;
    let width = obj.get("width")?.as_f64()?;
    let height = obj.get("height")?.as_f64()?;
    if width.is_finite() && height.is_finite() {
        Some((width, height))
    } else {
        None
    }
}

/// Whether a physical capsule size can define a visible frame at all: finite,
/// positive, and able to fit inside the window. Anything else is malformed
/// renderer input and falls back to the legacy window-frame behavior.
fn capsule_fits(window: (f64, f64), capsule: (f64, f64)) -> bool {
    capsule.0.is_finite()
        && capsule.1.is_finite()
        && capsule.0 > 0.0
        && capsule.1 > 0.0
        && capsule.0 <= window.0
        && capsule.1 <= window.1
}

/// A snap decision that actually docked: where to move the window and which
/// work-area edge it docked to.
///
/// The `edge` is what [`set_overlay_position`] reports back to the renderer
/// (`Some(edge)` = docked → compact idle capsule; `None` = the drop only got
/// clamped → expanded capsule).
#[derive(Debug, Clone, Copy, PartialEq)]
struct SnapLanding {
    /// Snapped window position, physical px.
    pos: (f64, f64),
    /// Work-area edge the landing hugs: `"left" | "right" | "top" | "bottom"`.
    edge: &'static str,
}

/// Pure snap decision for a dropped overlay position (all values physical px):
/// picks the work-area edge and computes the snapped window position, or
/// `None` when the drop should not snap at all.
///
/// - `window`: the overlay window's physical size (the capsule is centered in
///   it, so the centering offset between the two frames is derived here).
/// - `capsule`: the visible capsule's physical size, `None` = legacy
///   window-frame behavior (also the fallback for malformed sizes, see
///   [`capsule_fits`]).
/// - `area`: work area (x, y, w, h); `x, y`: dropped window position.
///
/// Capsule-frame snap (the default since the capsule is what the user sees):
/// the *capsule's* distance to each work-area edge picks the edge, and the
/// landing is the **half-hidden drawer** position: the capsule's **center
/// line** lands ON the work-area edge — half the capsule inside the screen,
/// half outside. Per edge (physical px):
/// `windowX = workLeft - capsuleOffsetX - capsuleW/2`,
/// `windowX = workRight - capsuleOffsetX - capsuleW/2`,
/// `windowY = workTop - capsuleOffsetY - capsuleH/2`,
/// `windowY = workBottom - capsuleOffsetY - capsuleH/2`.
/// Since `capsuleOffset + capsule/2 = window/2`, the docked window position is
/// the same for every capsule size: the standby and session capsules dock on
/// the same center line and never jump when they morph.
/// The edge test uses **signed** distances (positive = gap inside the work
/// area, zero = touching, negative = the capsule already sticks out past the
/// edge) and the winning edge is the *smallest* signed distance — the closest
/// touch or the deepest overflow. Any distance at or below
/// [`OVERLAY_SNAP_THRESHOLD`] snaps, so touching and overflowing both dock
/// (overflow is the stronger signal, 0.5.7); only a drop more than the
/// threshold clear of every edge
/// returns `None` (keep the drop, just clamp it). The decision is made on the
/// raw dropped coordinates — clamping happens afterwards and never feeds back
/// into it.
///
/// Legacy window-frame snap (`capsule: None`): the dropped *point* picks the
/// nearest edge and the *window* edge lands [`OVERLAY_EDGE_GAP`] from it,
/// unconditionally — exactly the historical behavior.
fn snap_overlay_position(
    window: (f64, f64),
    capsule: Option<(f64, f64)>,
    area: (f64, f64, f64, f64),
    x: f64,
    y: f64,
) -> Option<SnapLanding> {
    let (area_x, area_y, area_w, area_h) = area;
    let capsule = capsule.filter(|(w, h)| capsule_fits(window, (*w, *h)));
    let Some((capsule_w, capsule_h)) = capsule else {
        // Legacy window-frame behavior: nearest work-area edge to the dropped
        // point wins and the window edge lands OVERLAY_EDGE_GAP from it.
        let d_left = (x - area_x).abs();
        let d_right = (area_x + area_w - x).abs();
        let d_top = (y - area_y).abs();
        let d_bottom = (area_y + area_h - y).abs();
        let nearest = d_left.min(d_right).min(d_top).min(d_bottom);
        let (mut nx, mut ny, mut edge) = (x, y, "bottom");
        if nearest == d_left {
            nx = area_x + OVERLAY_EDGE_GAP;
            edge = "left";
        } else if nearest == d_right {
            nx = area_x + area_w - window.0 - OVERLAY_EDGE_GAP;
            edge = "right";
        } else if nearest == d_top {
            ny = area_y + OVERLAY_EDGE_GAP;
            edge = "top";
        } else {
            ny = area_y + area_h - window.1 - OVERLAY_EDGE_GAP;
        }
        return Some(SnapLanding {
            pos: (nx, ny),
            edge,
        });
    };

    // Capsule-frame snap: the capsule is centered in the window, so its offset
    // from each window edge is fixed for a given size.
    let offset_x = (window.0 - capsule_w) / 2.0;
    let offset_y = (window.1 - capsule_h) / 2.0;
    let capsule_left = x + offset_x;
    let capsule_top = y + offset_y;
    // Signed distance from each capsule side to its work-area edge: positive =
    // stops short of the edge (gap), zero = touching, negative = the capsule
    // sticks out past it. Distances MUST stay signed (0.5.7 regression fix):
    // `abs()` used to fold a deep overflow back into the `0..=48` window from
    // the other side, so a capsule dragged half past the edge (e.g. 52 px out)
    // read as "52 px away" and was rejected — "拖过头反而不吸".
    let d_left = capsule_left - area_x;
    let d_right = area_x + area_w - (capsule_left + capsule_w);
    let d_top = capsule_top - area_y;
    let d_bottom = area_y + area_h - (capsule_top + capsule_h);
    // Smallest signed distance = strongest edge signal (closest touch or
    // deepest overflow) and picks the edge; exact ties keep the historical
    // priority left > right > top > bottom (the if-chain order below).
    let nearest = d_left.min(d_right).min(d_top).min(d_bottom);
    // Magnetic threshold: snap when any side is within OVERLAY_SNAP_THRESHOLD
    // of its edge **or has crossed it** (every negative value qualifies, no
    // matter how deep the overflow). Only a drop still clear of every edge by
    // more than the threshold stays where it landed (the caller clamps it into
    // the work area and persists). The decision runs on the raw dropped
    // coordinates — never on a clamped position.
    if nearest > OVERLAY_SNAP_THRESHOLD {
        return None;
    }
    // Half-hidden drawer landing: the capsule's center line lands ON the
    // winning work-area edge — `window = workEdge - offset - capsule/2`
    // (half the capsule docked into the screen edge, half left visible).
    let (mut nx, mut ny, mut edge) = (x, y, "bottom");
    if nearest == d_left {
        nx = area_x - offset_x - capsule_w / 2.0;
        edge = "left";
    } else if nearest == d_right {
        nx = area_x + area_w - offset_x - capsule_w / 2.0;
        edge = "right";
    } else if nearest == d_top {
        ny = area_y - offset_y - capsule_h / 2.0;
        edge = "top";
    } else {
        ny = area_y + area_h - offset_y - capsule_h / 2.0;
    }
    Some(SnapLanding {
        pos: (nx, ny),
        edge,
    })
}

/// Outcome of a successful drop: the position applied to the window plus
/// whether it **docked** to a work-area edge.
struct PlacedOverlay {
    /// Position applied (and persisted), physical px.
    pos: (f64, f64),
    /// `Some(edge)` when the drop snapped to that edge (docked → renderer
    /// shows the compact idle capsule); `None` when it only got clamped.
    edge: Option<&'static str>,
}

/// Snap a dropped physical position to the nearest edge of the owning
/// monitor's work area and move the window there (returns the position for
/// persistence).
///
/// `capsule` is the renderer-measured capsule size in **logical** px (`None`
/// when the renderer sent nothing usable): with it, snapping happens in the
/// capsule's frame — the *visible capsule* docks **half-hidden** with its
/// center line on the work-area edge (drawer style), not the 280×64 window
/// frame around it. A drop more than [`OVERLAY_SNAP_THRESHOLD`] clear of
/// every edge is not snapped: it is only clamped and persisted as-is. Touching
/// or crossing an edge always docks (the distance test is signed — see
/// [`snap_overlay_position`]); the snap decision runs on the raw dropped
/// coordinates and the snapped landing overrides them, so a clamp can never
/// pull an overflowed drop back inside before the edge is judged.
fn place_overlay_snapped<R: tauri::Runtime>(
    app: &AppHandle<R>,
    win: &WebviewWindow<R>,
    x: f64,
    y: f64,
    capsule: Option<(f64, f64)>,
) -> Option<PlacedOverlay> {
    let frame = OverlayFrame::resolve(app, win, x, y)?;
    // Renderer capsule dims are logical px (DOM `offsetWidth`/`offsetHeight`);
    // the snap math is physical px, converted with the same monitor scale
    // `OverlayFrame` uses for the window size. Malformed sizes (see
    // `capsule_fits`) fall back to the legacy window-frame snap.
    let window = (frame.window_w, frame.window_h);
    let capsule_px = capsule
        .map(|(w, h)| (w * frame.monitor_scale, h * frame.monitor_scale))
        .filter(|(w, h)| capsule_fits(window, (*w, *h)));
    let area = (frame.area_x, frame.area_y, frame.area_w, frame.area_h);
    let landing = snap_overlay_position(window, capsule_px, area, x, y);
    let (tx, ty, edge) = match landing {
        Some(landing) => (landing.pos.0, landing.pos.1, Some(landing.edge)),
        None => (x, y, None),
    };
    // Capsule frame: clamp by the capsule center so a half-hidden dock (center
    // line on the work-area edge) is legal and survives untouched. Legacy
    // fallback keeps the historical whole-window clamp.
    let (sx, sy) = if capsule_px.is_some() {
        frame.clamp_center(tx, ty)
    } else {
        frame.clamp_window(tx, ty)
    };
    frame.apply(win, sx, sy);
    Some(PlacedOverlay {
        pos: (sx, sy),
        edge,
    })
}

/// Whether the user *wants* the always-on HUD capsule visible (the tray
/// toggle's persisted intent, `app.overlayVisible`). Auto-show paths (startup,
/// session start) honor it: a capsule hidden from the tray stays hidden even
/// when a session starts (recording and the middle-click / keyboard triggers
/// keep working without it). The tray "Show floating capsule" entry passes
/// `force` to [`overlay_show`] and overrides this intent, so it can always
/// bring the capsule back even if the flag ever drifts from reality.
fn overlay_visible<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<AppState>()
        .map(|s| s.config.load().app.overlay_visible)
        .unwrap_or(true)
}

/// Persist the capsule visibility flag and keep the tray "Show floating
/// capsule" checkmark in sync with it. Called after every show / hide so
/// `app.overlayVisible` always matches the state actually reached.
///
/// Thread-safe to call from anywhere: the config write runs under
/// `config.rs::CONFIG_LOCK` (worker-thread callers serialize with every other
/// writer), and the muda menu mutation is dispatched to the main thread
/// (same pattern as `windowing::schedule_main_window_destroy`) because this
/// also runs on the overlay-rebuild worker thread (`overlay_show`).
fn sync_overlay_visibility_flag<R: tauri::Runtime>(app: &AppHandle<R>, visible: bool) {
    if let Some(state) = app.try_state::<AppState>() {
        let stored = state.config.load().app.overlay_visible;
        if stored != visible {
            if let Err(e) = state.config.merge(&serde_json::json!({
                "app": { "overlayVisible": visible }
            })) {
                log::warn!("overlay visibility persist failed: {e}");
            }
        }
    }
    if let Err(e) = app.run_on_main_thread(move || {
        crate::tray::set_overlay_menu_checked(visible);
    }) {
        log::warn!("overlay menu checkmark sync failed: {e}");
    }
}

/// Show the HUD overlay window (standby capsule / recording feedback).
///
/// The window is repositioned (persisted drag position, else bottom-center of
/// the cursor's monitor) *before* it becomes visible so it never flashes at
/// its previous position: both calls travel through the same event-loop queue,
/// in order.
///
/// The Windows hardening (no activation + no DWM focus frame) is re-applied
/// around the show, idempotently: `show()` is the only call that can activate
/// the HUD, so `WS_EX_NOACTIVATE` must already be in place *before* it runs,
/// and the border attribute is set again afterwards in case anything reset it.
/// This is also the fallback for a setup-time pass that found no overlay
/// window yet - the HUD can never be shown un-hardened. The startup standby
/// show goes through this same path, so the always-on capsule is hardened too.
///
/// `force` bypasses the user-intent guard (`app.overlayVisible`): only the
/// tray "Show floating capsule" entry uses it, so that entry is always able to
/// revive the capsule. A missing (destroyed) overlay window is rebuilt on a
/// worker thread - creating a webview window while blocking the main thread
/// deadlocks on Windows (wry#583) and this runs from tray menu events too.
fn overlay_show<R: tauri::Runtime>(app: &AppHandle<R>, force: bool) {
    if !force && !overlay_visible(app) {
        return;
    }
    if let Some(win) = app.get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL) {
        show_overlay_window(app, &win);
    } else {
        let handle = app.clone();
        std::thread::spawn(
            move || match crate::windowing::ensure_overlay_window(&handle) {
                Some(win) => show_overlay_window(&handle, &win),
                None => log::error!("overlay_show: overlay window is unavailable"),
            },
        );
    }
}

/// Harden, position and show one existing overlay window, then sync the
/// persisted visibility flag to what actually happened.
///
/// **INVARIANT (0.5.9): no bounds change is ever applied to a *visible*
/// capsule.** A 1px resize of a visible transparent window is what makes
/// WebView2 present a white frame (WebView2Feedback#5607) - that was the
/// "点击瞬间白条/白闪" bug, and the patch that did it
/// (`clear_capsule_ghost_titlebars` on the `Focused` path) is gone. The
/// stale-bar mitigation therefore runs **before `show()`**, while the window is
/// still hidden, exactly like [`show_session_window`].
///
/// **0.5.7 shortcut:** when the capsule is *already* on screen - the normal case,
/// since the standby capsule is shown once at startup and stays up, and every
/// session start calls this path again through `start_session_internal` - only
/// `position_overlay` + the flag sync run: `show()` on an already visible window
/// buys nothing, and hardening was applied when it was shown (and is re-asserted
/// by `lib.rs`'s `Focused` handler, the only event that redraws the DWM focus
/// border).
fn show_overlay_window<R: tauri::Runtime>(app: &AppHandle<R>, win: &WebviewWindow<R>) {
    let already_visible = win.is_visible().unwrap_or(false);
    if already_visible {
        // Keep the capsule anchored at its persisted spot (a no-op while the
        // coordinates are unchanged) and leave its surface completely alone.
        crate::windowing::trace(
            "overlay show: already visible -> position+flag only (no show/harden/nudge)",
        );
        position_overlay(app, win);
        sync_overlay_visibility_flag(app, true);
        return;
    }
    crate::windowing::trace("overlay show: hidden -> harden+position+nudge(hidden)+show+harden");
    crate::windowing::harden_overlay_window(win);
    position_overlay(app, win);
    // Stale-bar mitigation while the window is still HIDDEN, mirroring
    // `show_session_window`: the 1px nudge is a bounds change, and a bounds
    // change on a *visible* transparent window is what makes WebView2 present a
    // white frame (WebView2Feedback#5607) - that was the 0.5.9 white-flash bug.
    // A hidden window's repaint cannot be seen. The mitigation itself is only
    // relevant for WebView2 runtimes older than Edge 146 (the 144.x ghost
    // titlebar, tauri#14764); on a patched runtime it is a cheap no-op.
    // INVARIANT: never call this after `show()`.
    crate::windowing::clear_webview_ghost_titlebar(win);
    if win.show().is_ok() {
        crate::windowing::harden_overlay_window(win);
        sync_overlay_visibility_flag(app, true);
    }
}

/// Hide the HUD overlay window immediately (tray "hide floating capsule" and
/// closing the capsule window). Also persists the hidden intent so a session
/// start will not resurrect the capsule.
///
/// INVARIANT: this only ever touches the `overlay` window — the session
/// capsule (fixed bottom-center) is deliberately **not** hidden here: a tray
/// toggle of the standby capsule must never take the session capsule down.
fn overlay_hide<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL) {
        let _ = win.hide();
    }
    sync_overlay_visibility_flag(app, false);
}

/// Position (once, at the fixed bottom-center spot of the cursor's monitor)
/// and show one existing session capsule window, re-applying the Windows
/// hardening around the show exactly like [`show_overlay_window`] does.
///
/// **0.5.7 white-flash fix - the order matters.** The ghost-titlebar nudge
/// ([`crate::windowing::clear_webview_ghost_titlebar`]) is a *bounds change*, and
/// a bounds change on a **visible** transparent window can make WebView2/DWM
/// present a frame from underneath the page (WebView2Feedback#5607: a white flash
/// "when transforming the bounds of the WebView") - the flash the user reported
/// after 0.5.6. So the nudge now runs **before `show()`**, while the window is
/// still hidden (and, because of [`hide_session`], still parked off-screen): the
/// repaint it forces cannot be seen, and the window is shown already clean.
///
/// The old post-`show()` nudge had no visible benefit to lose: the session
/// capsule is `WS_EX_NOACTIVATE` (it never activates) and is never dragged, so
/// neither of the ghost titlebar's triggers (drag / focus change, tauri#14764)
/// applies to it once it is on screen - and the 0.5.6 field test reported only a
/// background flash on this window, never a bar. Order is geometry-safe:
/// `set_size` keeps the window's position (tao uses `SWP_NOMOVE`), so anchoring
/// first and nudging second cannot move the capsule.
fn show_session_window<R: tauri::Runtime>(app: &AppHandle<R>, win: &WebviewWindow<R>) {
    crate::windowing::trace("session show: harden -> position -> nudge(hidden) -> show -> harden");
    crate::windowing::harden_overlay_window(win);
    // 1) anchor at the target spot, 2) clear the stale WebView2 layer while the
    // window is hidden (invisible repaint), 3) show the already-clean window.
    position_session_bottom_center(app, win);
    crate::windowing::clear_webview_ghost_titlebar(win);
    if win.show().is_ok() {
        crate::windowing::harden_overlay_window(win);
    }
}

/// Show the session capsule window, unconditionally and independently of the
/// overlay's visibility: the tray "hide floating capsule" toggle must never
/// suppress it (hard invariant: PTT hotkey / middle-click with the overlay
/// hidden still shows the bottom-center capsule). A destroyed window is
/// rebuilt on a worker thread (wry#583: never create a webview window while
/// blocking the main thread), mirroring [`overlay_show`].
///
/// Callers: `start_session_internal` (every session start, whatever the
/// trigger) and translate feedback ([`session_show_for_feedback`]).
fn session_show<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window(crate::windowing::SESSION_WINDOW_LABEL) {
        show_session_window(app, &win);
    } else {
        let handle = app.clone();
        std::thread::spawn(
            move || match crate::windowing::ensure_session_window(&handle) {
                Some(win) => show_session_window(&handle, &win),
                None => log::error!("session_show: session window is unavailable"),
            },
        );
    }
}

/// Off-screen "park" position for the session capsule while it is hidden.
///
/// Why this exists (0.5.7 white-flash fix): hiding/showing a **transparent**
/// WebView2 window can present a frame from the layer underneath the page
/// (WebView2's white default background / the window's own surface) before the
/// content for the new state exists - tauri#14515, "Creating a hidden transparent
/// window results in a white flash when displayed". The reporter's verified
/// workaround is to park the window **outside every monitor before hiding it**,
/// so whatever frame is presented is physically invisible.
///
/// The park point is derived from the real monitor layout (the union of every
/// monitor, pushed past its bottom-right corner) instead of the issue's
/// hard-coded `-9999, -9999`: a wide multi-monitor wall can extend past `-9999`
/// and would drag a hard-coded park point back onto a screen. Falls back to the
/// historical constant only when the monitor list is unavailable.
fn session_park_position<R: tauri::Runtime>(app: &AppHandle<R>) -> PhysicalPosition<i32> {
    let monitors = app.available_monitors().unwrap_or_default();
    let (mut right, mut bottom) = (i32::MIN, i32::MIN);
    for monitor in &monitors {
        let pos = monitor.position();
        let size = monitor.size();
        right = right.max(pos.x.saturating_add(size.width as i32));
        bottom = bottom.max(pos.y.saturating_add(size.height as i32));
    }
    if right == i32::MIN || bottom == i32::MIN {
        // No monitor information: fall back to the documented constant.
        return PhysicalPosition::new(-9999, -9999);
    }
    // 1000 physical px past the virtual desktop's bottom-right corner: far
    // outside every work area, and still a valid i32.
    PhysicalPosition::new(right.saturating_add(1000), bottom.saturating_add(1000))
}

/// Hide the session capsule window (session ended / returned to standby).
///
/// **0.5.7 white-flash fix:** the window is parked outside every monitor
/// ([`session_park_position`]) *before* it is hidden, so the frame that `hide()`
/// can present on a transparent window is physically invisible (tauri#14515's
/// reporter: "there was still a white screen when the window was hidden. To fix
/// that, I first moved the window off-screen ... this eliminated the hidden white
/// screen"). It also means the next `session_show` starts from an off-screen
/// position; [`show_session_window`] always re-anchors before showing.
///
/// Unlike [`overlay_hide`] this never touches the overlay or its persisted
/// visibility flag — the two windows are fully decoupled. Public for the
/// `CloseRequested` handlers in `lib.rs` / `windowing.rs`, which convert a
/// renderer close into a hide.
pub fn hide_session<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window(crate::windowing::SESSION_WINDOW_LABEL) {
        let park = session_park_position(app);
        crate::windowing::trace(&format!(
            "session hide: park=({},{}) then hide",
            park.x, park.y
        ));
        let _ = win.set_position(park);
        let _ = win.hide();
    }
}

/// Show the session capsule for non-session feedback (`translate.rs`: the
/// selected-text translation success / error flash). Shares the capsule's
/// bottom-center visuals so the feedback appears even when the overlay
/// capsule is hidden from the tray. No-op while a voice session owns the
/// capsule — its geometry must not be re-anchored mid-session (0.5.4
/// geometry invariant), and it already shows the session's own state.
pub(crate) fn session_show_for_feedback<R: tauri::Runtime>(app: &AppHandle<R>) {
    let active = app
        .try_state::<AppState>()
        .map(|s| {
            s.session
                .lock()
                .map(|session| {
                    matches!(
                        session.status,
                        SessionStatus::Recording | SessionStatus::Processing
                    )
                })
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !active {
        session_show(app);
    }
}

/// Switch the HUD to its standby state without touching visibility: the
/// capsule is a permanent launcher now (idle -> recording -> ... -> idle), so
/// session ends return to idle instead of hiding the window.
///
/// This is also the **single funnel for "session capsule down"**: every path
/// back to standby (session success / error display timeout, cancel, quiet
/// mis-tap, tray forced-show while idle, translate feedback timeout, startup)
/// lands here, so hiding the session window in exactly this one place keeps
/// "session capsule visible ⇔ a session (or feedback flash) is in flight".
fn overlay_emit_idle<R: tauri::Runtime>(app: &AppHandle<R>) {
    hide_session(app);
    crate::events::overlay_update(app, &serde_json::json!({ "status": "idle" }));
}

/// Show the HUD capsule in its standby state (startup, tray "show").
pub fn show_overlay_idle<R: tauri::Runtime>(app: &AppHandle<R>) {
    overlay_show(app, false);
    overlay_emit_idle(app);
}

/// Show the HUD capsule because the user explicitly asked for it from the tray
/// ("Show floating capsule"). Must always work: it overrides the persisted
/// hidden intent and re-asserts the flag.
pub fn show_overlay_forced<R: tauri::Runtime>(app: &AppHandle<R>) {
    overlay_show(app, true);
    // Only reset the capsule to standby when no session is in flight; an
    // active recording / processing state keeps its own updates flowing.
    let active = app
        .try_state::<AppState>()
        .map(|s| {
            s.session
                .lock()
                .map(|session| {
                    matches!(
                        session.status,
                        SessionStatus::Recording | SessionStatus::Processing
                    )
                })
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !active {
        overlay_emit_idle(app);
    }
}

/// Hide the HUD capsule (tray "hide floating capsule", closing the capsule
/// window). PTT keyboard and middle-click triggers are unaffected; session
/// starts simply keep the capsule hidden.
pub fn hide_overlay<R: tauri::Runtime>(app: &AppHandle<R>) {
    overlay_hide(app);
}

/// How long a plain success flash stays on the capsule before standby.
const SUCCESS_FEEDBACK_MS: u64 = 1200;
/// How long a success flash carrying a fallback note (`note`) stays readable.
const NOTE_FEEDBACK_MS: u64 = 3000;
/// How long an error stays readable. Errors surface while the user is looking
/// at *another* application (PTT dictation), so the capsule is often the only
/// feedback surface — a 1.2s flash is unreadable for anything beyond a few
/// characters.
pub(crate) const ERROR_FEEDBACK_MS: u64 = 6000;

/// Resolved UI language for Rust-side user-facing strings (`zh` / `en`).
/// Mirrors `tray::labels_for` — hardcoded Chinese is a known debt.
pub(crate) fn ui_language<R: tauri::Runtime>(app: &AppHandle<R>) -> &'static str {
    let state = app.state::<AppState>();
    let lang = state.language.lock().unwrap().clone();
    if lang.starts_with("en") {
        "en"
    } else {
        "zh"
    }
}

/// Return the HUD to standby after a short delay so the final success / error
/// state stays readable. We re-check the session status first so a newly
/// started session is never reset to idle.
///
/// `pub(crate)`: `translate.rs` reuses this instead of keeping a private copy
/// with the same semantics.
pub(crate) fn overlay_idle_later<R: tauri::Runtime>(app: &AppHandle<R>) {
    overlay_idle_later_after(app, SUCCESS_FEEDBACK_MS);
}

/// [`overlay_idle_later`] with an explicit dwell time (error / fallback-note
/// states need longer than the plain success flash).
pub(crate) fn overlay_idle_later_after<R: tauri::Runtime>(app: &AppHandle<R>, delay_ms: u64) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        let active = handle
            .state::<AppState>()
            .session
            .lock()
            .map(|s| {
                matches!(
                    s.status,
                    SessionStatus::Recording | SessionStatus::Processing
                )
            })
            .unwrap_or(false);
        if !active {
            overlay_emit_idle(&handle);
        }
    });
}

/// 胶囊旁常驻软提示（任意文案）：会话尚未开始的配置类问题（缺 API Key、
/// 热键回退）只有待机胶囊这个常驻可见面，session 窗此时并不存在。
pub(crate) fn flash_capsule_notice<R: tauri::Runtime>(app: &AppHandle<R>, message: &str) {
    crate::events::capsule_hint(app, &serde_json::json!({ "message": message }));
}

/// Record and broadcast a session error, reset the state machine to `Idle`
/// (so it can never get stuck in `Processing`), surface it on the HUD, and
/// schedule the return to the standby capsule. Every stop failure path funnels
/// through here.
fn emit_session_error<R: tauri::Runtime>(app: &AppHandle<R>, state: &AppState, message: String) {
    // Ending the session (even by failure) invalidates middle-button
    // ownership: a later middle-button release must not try to stop anything.
    crate::mouse::clear_owned_session();
    if let Ok(mut session) = state.session.lock() {
        // A cancelled session already settled back to idle on the user's
        // request: a late failure (in-flight ASR/LLM error after the cancel
        // button) must not toast or re-enter the state machine.
        if session.cancelled {
            log::debug!("session error after cancel, suppressed: {message}");
            return;
        }
        session.fail(message.clone());
        // `fail` marks Error; reset to Idle so the next PTT press is accepted
        // and the session is never left in Processing.
        session.status = SessionStatus::Idle;
    }
    crate::events::session_error(app, &serde_json::json!({ "message": message.clone() }));
    crate::events::overlay_update(
        app,
        &serde_json::json!({ "status": "error", "message": message }),
    );
    overlay_idle_later_after(app, ERROR_FEEDBACK_MS);
}

/// Wait until the recorder confirms its final flush (end marker) or the
/// timeout elapses. Avoids both truncating the tail (too short a fixed sleep)
/// and always paying the worst case when the marker arrives early.
async fn wait_for_flush(state: &AppState, timeout_ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let done = state
            .session
            .lock()
            .map(|s| s.streaming_final || s.final_chunk_seen)
            .unwrap_or(true);
        if done || std::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// "Nothing is recording" sentinel returned by [`stop_session_inner`]'s claim
/// step. The session time-limit watchdog compares against it to tell "lost the
/// race to a normal stop" (stay silent — never emit a bogus "no recording"
/// toast, mouse.rs rule) from a real failure that must reset the state machine.
/// Also returned when an in-flight stop finds its session cancelled (or
/// replaced by a newer one) — same silent handling in
/// [`stop_session_internal`].
const ERR_NOT_RECORDING: &str = "当前没有正在进行的录音。";

/// invoke 边界尺寸护栏（字节）：LLM 入参 / 显式复制文本的上限。听写会话
/// 最长 5 分钟，正常转写远低于此；上限只防异常 / 恶意渲染层把无限负载
/// 转进付费端点或剪贴板（0.15 审计 MEDIUM）。
const MAX_LLM_INPUT_BYTES: usize = 64 * 1024;

/// Whether an in-flight stop still owns the session it claimed: the id has not
/// been replaced by a newer session and the user has not cancelled it. When
/// this turns false the stop's result must be discarded silently (no inject,
/// no `complete`, no success events).
fn session_still_owned<R: tauri::Runtime>(app: &AppHandle<R>, claimed_id: &str) -> bool {
    app.try_state::<AppState>()
        .and_then(|state| {
            state
                .session
                .lock()
                .map(|session| session.id == claimed_id && !session.cancelled)
                .ok()
        })
        .unwrap_or(false)
}

/// Below this captured-session length (ms), a session that recorded no audio at
/// all is treated as a mis-tap / quick click and settles silently — no error
/// toast, empty transcript, straight back to idle (product decision: 误触/快速
/// 点击静默不报错).
///
/// Why 250ms: `getUserMedia` typically needs ~100-200ms to hand over the first
/// audio frames, so a press-release shorter than that can reach the stop path
/// before anything was ever capturable — that is not a microphone failure and
/// must not alarm the user. A session that long (or longer) with zero samples
/// means the mic really produced nothing, so the original "没有录到声音" error
/// stays.
const EMPTY_SESSION_QUIET_MS: u64 = 250;

/// Pure decision for a session that ended with no audio: whether it settles
/// quietly (empty transcript, back to idle) instead of reporting
/// "没有录到声音，请检查麦克风后重试。". `has_audio` is true when any PCM or
/// classic chunk was captured.
///
/// Product decision (0.5.x): a mis-tap or very quick click runs the full
/// start → stop chain before the microphone stream is ready; that must be
/// silent, while a real hold ([`EMPTY_SESSION_QUIET_MS`] or longer) that
/// captured nothing keeps the microphone-failure error.
fn empty_session_is_quiet(elapsed_ms: u64, has_audio: bool) -> bool {
    !has_audio && elapsed_ms < EMPTY_SESSION_QUIET_MS
}

/// Shared finalize path used by the stop command and PTT release.
///
/// Wraps the fallible work so that *every* failure path (empty key, non-2xx
/// HTTP, empty transcript, no audio) emits an
/// `error` event, updates the HUD and resets the session state — except a
/// lost claim ([`ERR_NOT_RECORDING`]): a losing stop to a concurrent winner
/// (or one racing a cancel) must stay silent and must NEVER reset the
/// winner's in-flight state machine (same rule as the watchdog and
/// mouse.rs's stale middle-button release).
pub async fn stop_session_internal<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<String, String> {
    match stop_session_inner(app).await {
        Ok(text) => Ok(text),
        Err(err) if err == ERR_NOT_RECORDING => {
            log::debug!("stop_session: claim lost or session cancelled, staying silent");
            Err(err)
        }
        Err(err) => {
            let state = app.state::<AppState>();
            emit_session_error(app, &state, err.clone());
            Err(err)
        }
    }
}

/// 流式打字机的自动回退护栏：`stop_session_inner` 任何提前返回（错误、
/// 取消、会话易主）都把已打进焦点的流式文本整段退掉——「绝不注入用户已
/// 取消的文本」对流式路径同样成立。正常收尾走 [`Self::disarm`] 解除后
/// 显式差分收尾（[`inject::FocusTypewriter::finish`]）。
struct TypewriterUndoGuard(Option<inject::SharedTypewriter>);

impl TypewriterUndoGuard {
    fn handle(&self) -> Option<inject::SharedTypewriter> {
        self.0.clone()
    }

    fn disarm(&mut self) -> Option<inject::SharedTypewriter> {
        self.0.take()
    }
}

impl Drop for TypewriterUndoGuard {
    fn drop(&mut self) {
        if let Some(tw) = self.0.take() {
            inject::abort_typewriter(&tw);
        }
    }
}

async fn stop_session_inner<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let state = app.state::<AppState>();

    // Any stop attempt (PTT release, `stop_session`, middle-button worker)
    // invalidates middle-button ownership before the session state changes.
    crate::mouse::clear_owned_session();

    // Session length at the moment the stop is claimed, before `wait_for_flush`
    // can add up to 1200ms: the empty-session quiet decision must see the real
    // press → release duration, not duration + flush latency. A clock that
    // moved backwards reads as "just started" (saturating_sub), which at worst
    // turns a rare error toast into silence — the product decision's bias.
    let session_elapsed_ms = {
        let mut session = state.session.lock().map_err(|e| e.to_string())?;
        if session.status != SessionStatus::Recording {
            return Err(ERR_NOT_RECORDING.into());
        }
        session.status = SessionStatus::Processing;
        now_ms().saturating_sub(session.started_at)
    };

    // Ask the recorder window to stop and flush a final PCM/chunk marker.
    let session_id = {
        let session = state.session.lock().map_err(|e| e.to_string())?;
        session.id.clone()
    };
    crate::events::recorder_event(app, "stop-recording", &session_id);
    crate::events::overlay_update(app, &serde_json::json!({ "status": "processing" }));

    // Wait for the recorder to flush its tail. The worklet flush waits up to
    // 1000ms (AudioRecorder.tsx), so allow a little more but return as soon as
    // the final marker arrives instead of always sleeping the full duration.
    wait_for_flush(&state, 1200).await;

    let config = state.config.load();
    let (wav, duration_ms) = {
        let mut session = state.session.lock().map_err(|e| e.to_string())?;
        // Real audio duration from buffered PCM samples (computed before the
        // buffer is drained by take_pcm_wav, under the same session lock).
        let sample_rate = if session.sample_rate > 0 {
            session.sample_rate as u64
        } else {
            16_000
        };
        let pcm_duration_ms = (session.pcm.len() as u64) * 1000 / sample_rate;
        let wav = session.take_pcm_wav();
        // Classic chunk fallback (webm blobs) has no reliable duration: keep None there.
        let duration_ms = if wav.len() > 44 {
            Some(pcm_duration_ms)
        } else {
            None
        };
        (wav, duration_ms)
    };

    // 流式打字机（纯转写，`inject.streamTyping`）：ASR 增量边到边打进焦点，
    // 中间词修订快速退格改。护栏见 `TypewriterUndoGuard`——任何提前返回
    // （错误 / 取消 / 会话易主）都把已打内容整段退掉。
    let mut typing_guard = TypewriterUndoGuard(
        inject::stream_typing_allowed(
            config.inject.stream_typing,
            &config.inject.mode,
            config.llm_refine.enabled,
            config.llm_refine.translate_output,
        )
        .then(|| Arc::new(Mutex::new(inject::FocusTypewriter::new()))),
    );

    // Transcribe with the configured cloud ASR provider (dialect-dispatched).
    let raw_text = if wav.len() > 44 {
        let (api_key, base, model, dialect) = cloud_asr_credentials(&config);
        if api_key.trim().is_empty() {
            return Err("云端 API Key 为空，请到「设置 - 云端识别」填写。".into());
        }
        // Owned: hotwords make the instruction non-static; bound before CloudCall
        // so the borrow outlives the struct.
        let instruction = asr::chat_audio_instruction_with_hotwords(
            &config.asr.cloud_preset,
            &config.asr.language,
            &config.asr.hotwords,
        );
        let call = asr::CloudCall {
            api_key: &api_key,
            base_url: &base,
            model: &model,
            language: &config.asr.language,
            dialect,
            instruction: &instruction,
            hotwords: &config.asr.hotwords,
        };
        match dialect {
            // The transcriptions endpoint has no chat delta stream: non-stream only.
            asr::CloudDialect::OpenaiTranscribe => asr::transcribe_cloud(&call, &wav).await?,
            _ => {
                // Stream the response so the HUD can show the transcript as it
                // grows (perceived latency); any stream failure falls back to one
                // non-stream retry below. 流式打字机同步吃增量：稳定前缀不动，
                // 修订退格改；会话被取消则整段退掉并忽略后续增量。
                let on_partial = {
                    let app = app.clone();
                    let typewriter = typing_guard.handle();
                    let session_id = session_id.clone();
                    move |partial: &str| {
                        // 会话被取消后增量一律静默：不再刷 HUD（否则把取消后的
                        // idle 盖回 processing）、不再键入，已打内容整段退掉。
                        if !session_still_owned(&app, &session_id) {
                            if let Some(tw) = &typewriter {
                                let mut tw = tw.lock().unwrap_or_else(PoisonError::into_inner);
                                if !tw.stopped() {
                                    tw.abort();
                                }
                            }
                            return;
                        }
                        crate::events::overlay_update(
                            &app,
                            &serde_json::json!({
                                "status": "processing",
                                "processingStage": "transcribing",
                                "transcript": partial,
                            }),
                        );
                        if let Some(tw) = &typewriter {
                            let mut tw = tw.lock().unwrap_or_else(PoisonError::into_inner);
                            if !tw.stopped() {
                                if let Err(e) = tw.update(partial) {
                                    log::warn!("stream typing failed: {e}");
                                }
                            }
                        }
                    }
                };
                match asr::transcribe_cloud_stream(&call, &wav, on_partial).await {
                    Ok(text) => text,
                    Err(e) => {
                        log::warn!("streaming ASR failed ({e}), retrying non-stream");
                        // 退掉打字机已打进焦点的半截增量，再走非流式整段注入——
                        // 否则重试成功后目标应用会出现重复/错乱文本。
                        if let Some(tw) = typing_guard.handle() {
                            inject::abort_typewriter(&tw);
                        }
                        // 热词二段回退已在流式路径消耗过，非流式重试直接用
                        // 无 system 的载荷，避免最坏 4 次整段上传。
                        let call_retry = asr::CloudCall {
                            hotwords: &[],
                            ..call
                        };
                        asr::transcribe_cloud(&call_retry, &wav).await?
                    }
                }
            }
        }
    } else {
        // Fall back to any classic chunk blobs if PCM was empty.
        let chunks = {
            let session = state.session.lock().map_err(|e| e.to_string())?;
            let mut all = Vec::new();
            for (_idx, buf) in session.chunks.iter() {
                all.extend_from_slice(buf);
            }
            all
        };
        if chunks.is_empty() {
            // Mis-tap / quick click: session ended before the mic produced
            // anything (`has_audio` false by construction here — PCM was empty
            // and no classic chunks arrived). Per product decision such short
            // sessions settle silently back to idle: complete with an empty
            // transcript, skip the `error` / `transcription` events (a toast
            // would defeat "不弹错误") and the success flash alike.
            if empty_session_is_quiet(session_elapsed_ms, false) {
                {
                    let mut session = state.session.lock().map_err(|e| e.to_string())?;
                    // Cancelled while the recorder was shutting down: the
                    // quiet settle must not repaint state over the cancel.
                    if session.cancelled {
                        return Err(ERR_NOT_RECORDING.into());
                    }
                    session.complete(String::new());
                }
                overlay_emit_idle(app);
                return Ok(String::new());
            }
            // A real hold that captured nothing is a microphone failure: keep
            // the original error so the user can act on it.
            return Err("没有录到声音，请检查麦克风后重试。".into());
        }
        // If the recorder sent wav/webm chunks, try cloud ASR on the first non-empty one
        // after wrapping wav or using raw if already wav.
        let audio = chunks;
        let (api_key, base, model, dialect) = cloud_asr_credentials(&config);
        if api_key.trim().is_empty() {
            return Err("云端 API Key 为空，请到「设置 - 云端识别」填写。".into());
        }
        let instruction = asr::chat_audio_instruction_with_hotwords(
            &config.asr.cloud_preset,
            &config.asr.language,
            &config.asr.hotwords,
        );
        let call = asr::CloudCall {
            api_key: &api_key,
            base_url: &base,
            model: &model,
            language: &config.asr.language,
            dialect,
            instruction: &instruction,
            hotwords: &config.asr.hotwords,
        };
        asr::transcribe_cloud(&call, &audio).await?
    };

    // 规则档口水词清理作用在 ASR 直出文本上，先于 refine/translate，
    // 因此在润色关闭时也生效（兜底）。`llm` 档 + 润色开启时此处原样
    // 透传，由精炼 prompt 处理（仍是单次调用）。流式 partial/HUD 路径
    // 不经过这里，不受影响。
    let mut final_text = filler::cleanup_stage(
        &raw_text,
        &config.llm_refine.filler_cleanup,
        config.llm_refine.enabled,
    );

    // Fallback note surfaced on the success flash (`note`): when a pipeline
    // stage silently degrades (refine / translate / inject), the capsule must
    // say so — otherwise the user reads "success" and assumes the feature is
    // broken. Last failure wins (inject runs last and is the most severe).
    let mut fallback_note: Option<&'static str> = None;
    // 语音听写链路中实际成功产出的润色 / 语音翻译记录，待通过会话归属校验后统一入史与累计统计。
    let mut refined_entry: Option<(String, String, llm::LlmUsage)> = None;
    let mut translated_entry: Option<(String, String, String, llm::LlmUsage)> = None;

    // Optional refine / translate via LLM
    if !final_text.trim().is_empty() && config.llm_refine.enabled {
        crate::events::overlay_update(
            app,
            &serde_json::json!({
                "status": "processing",
                "processingStage": "refining",
                "transcript": final_text,
            }),
        );
        let before_refine = final_text.clone();
        match llm::refine_text_with_usage(&before_refine, &config.llm_refine, &config.asr.hotwords)
            .await
        {
            Ok((processed, usage)) if !processed.trim().is_empty() => {
                refined_entry = Some((before_refine, processed.clone(), usage));
                final_text = processed;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("refine failed, using raw transcript: {e}");
                fallback_note = Some("refine-failed");
            }
        }
    }

    // `translate_output` used to be OR-ed into the refine condition above while
    // only refine_text was ever called, so enabling translation alone did
    // nothing. Run the translator on its own (after refine when both are on).
    if !final_text.trim().is_empty() && config.llm_refine.translate_output {
        crate::events::overlay_update(
            app,
            &serde_json::json!({
                "status": "processing",
                "processingStage": "translating",
                "transcript": final_text,
            }),
        );
        let before_translate = final_text.clone();
        let resolved_lang = crate::translate::resolve_target_language(
            app,
            Some(&config.translation.target_language),
        );
        match llm::translate_text_with_usage(&before_translate, &resolved_lang, &config.llm_refine)
            .await
        {
            Ok((translated, usage)) if !translated.trim().is_empty() => {
                translated_entry =
                    Some((before_translate, translated.clone(), resolved_lang, usage));
                final_text = translated;
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("translate failed, using untranslated text: {e}");
                fallback_note = Some("translate-failed");
            }
        }
    }

    // Commit point: everything after this records history and injects text.
    // A cancel (or a newer session) that landed while ASR / LLM was in flight
    // discards the result silently — never inject text the user cancelled
    // （流式路径由 `typing_guard` Drop 整段退掉已打内容）。
    if !session_still_owned(app, &session_id) {
        return Err(ERR_NOT_RECORDING.into());
    }

    // 流式打字机收尾（护栏解除后显式处理）：已有内容打进焦点 → 终稿差分
    // 收尾（口水词清理等修订退格改）；终稿被清空则整段退掉不留垃圾；
    // 无内容（流未走到增量）/ 中途失败（已回退）→ 沿用整体注入。
    let typewriter = typing_guard.disarm();
    let mut typewriter_committed = false;
    if let Some(tw) = &typewriter {
        let mut tw = tw.lock().unwrap_or_else(PoisonError::into_inner);
        if tw.has_typed() && !tw.stopped() {
            typewriter_committed = true;
            if final_text.trim().is_empty() {
                tw.abort();
            } else if let Err(e) = tw.finish(&final_text) {
                log::warn!("typewriter finish failed ({e}); falling back to whole-text inject");
                typewriter_committed = false;
            } else if !session_still_owned(app, &session_id) {
                // 差分键入期间被取消：整段退掉——「绝不注入用户已取消的文本」
                // 对流式收尾的这段窗口同样成立。
                tw.abort();
                return Err(ERR_NOT_RECORDING.into());
            }
        }
    }

    if !final_text.trim().is_empty() {
        // Lifetime stats live in their own store (never pruned, immune to
        // history deletion). Record BEFORE `HistoryManager::add`: on first run
        // the stats backfill seeds from raw history, and if this item were
        // already in history at that point it would be counted twice.
        if let Err(e) = StatsManager::record_add(&final_text, duration_ms) {
            log::warn!("stats record failed: {e}");
        }
        if let Err(e) = HistoryManager::add(final_text.clone(), duration_ms) {
            log::warn!("history record failed: {e}");
        }
        // 若本次语音输入触发了润色 / 语音输入后翻译，按真实先后串行累计统计并写入对应历史，
        // 避免并发 spawn 导致时间戳与历史顺序倒置，并统一发送一次 `stats-updated`。
        let mut sequential_actions: Vec<(
            crate::history::ActionHistoryKind,
            crate::history::ActionSource,
            String,
            String,
            Option<String>,
            llm::LlmUsage,
        )> = Vec::new();
        if let Some((orig, polished, usage)) = refined_entry {
            sequential_actions.push((
                crate::history::ActionHistoryKind::Polish,
                crate::history::ActionSource::Dictation,
                orig,
                polished,
                None,
                usage,
            ));
        }
        if let Some((orig, translated, target_lang, usage)) = translated_entry {
            sequential_actions.push((
                crate::history::ActionHistoryKind::Translate,
                crate::history::ActionSource::Dictation,
                orig,
                translated,
                Some(target_lang),
                usage,
            ));
        }
        if sequential_actions.is_empty() {
            crate::events::stats_updated(app);
        } else {
            crate::translate::record_actions_sequential_later(app, sequential_actions);
        }
        // 注入按 `inject.mode` 分派（设计 2.2）；只写剪贴板或失败时发
        // `inject-fallback` 让 HUD 软提示，失败时文本已尽力留在剪贴板。
        // 流式打字机已把内容打进焦点时只做终稿差分收尾，不再整体注入。
        if !typewriter_committed {
            let inject_mode = state.config.load().inject.mode;
            match inject::inject_text_with_mode(&final_text, &inject_mode) {
                Ok(inject::InjectOutcome::Injected) => {}
                Ok(inject::InjectOutcome::Copied) => {
                    crate::events::inject_fallback(
                        &app,
                        &serde_json::json!({ "reason": "copied" }),
                    );
                }
                Err(e) => {
                    log::warn!("text injection failed: {e}");
                    fallback_note = Some("inject-failed");
                    crate::events::inject_fallback(app, &serde_json::json!({ "reason": "failed" }));
                }
            }
        }
    }

    {
        let mut session = state.session.lock().map_err(|e| e.to_string())?;
        // Cancelled right around the injection: skip the success repaint and
        // the transcription event — the capsule already settled to idle.
        if session.cancelled || session.id != session_id {
            log::debug!("stop_session: cancelled after inject, skipping success state");
            return Ok(final_text);
        }
        session.complete(final_text.clone());
    }

    let mut success_payload = serde_json::json!({
        "status": "success",
        "transcript": final_text,
    });
    if let Some(note) = fallback_note {
        success_payload["note"] = serde_json::Value::String(note.to_string());
    }
    crate::events::overlay_update(app, &success_payload);
    crate::events::transcription(app, &final_text);
    overlay_idle_later_after(
        app,
        if fallback_note.is_some() {
            NOTE_FEEDBACK_MS
        } else {
            SUCCESS_FEEDBACK_MS
        },
    );
    Ok(final_text)
}

pub fn start_session_internal<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<Value, String> {
    crate::windowing::trace("session start: entry (hotkey / middle-click / HUD tap)");
    let state = app.state::<AppState>();
    let config = state.config.load();
    // 预检：缺云端 Key 就别让用户白说一遍——此前只在 stop 的 ASR 路径查，
    // 音频已录完才报错、整段作废（0.19 审计 high）。提示走待机胶囊软提示
    // （会话未开始，session 窗此时并不可见）。
    let (api_key, _, _, _) = cloud_asr_credentials(&config);
    if api_key.trim().is_empty() {
        let msg = if ui_language(app) == "en" {
            "Cloud API key is empty. Fill it in under Settings → Cloud recognition."
        } else {
            "云端 API Key 为空，请到「设置 - 云端识别」填写。"
        };
        // 双通道（与热键回退同款）：胶囊可能被用户隐藏，只发待机胶囊会完全静默。
        flash_capsule_notice(app, msg);
        crate::events::hint(app, &serde_json::json!({ "message": msg }));
        return Err(msg.into());
    }
    // Prefer streaming capture so we always get PCM for cloud ASR.
    let payload = {
        let mut session = state.session.lock().map_err(|e| e.to_string())?;
        // Reject any session that is not fully settled. `Recording` is the
        // long-standing "Already recording" case; `Processing` is the critical
        // one: transcription + refine + translate can run 60s+, and starting
        // over it (`session.start(true)`) would silently orphan the in-flight
        // session and lose its transcript. This guard is the single entry
        // point for all three triggers (keyboard PTT, middle button, HUD
        // capsule pointerdown), so all of them are covered. The rejection is
        // still *felt*: a capsule nudge replays the badge pop so a busy state
        // never reads as a dead hotkey (0.19 audit).
        match session.status {
            SessionStatus::Idle | SessionStatus::Completed | SessionStatus::Error => {}
            SessionStatus::Recording | SessionStatus::Processing => {
                let reason = if matches!(session.status, SessionStatus::Recording) {
                    "Already recording"
                } else {
                    "Processing in progress"
                };
                drop(session);
                crate::events::capsule_nudge(app);
                return Err(reason.into());
            }
        }
        session.start(true)
    };
    // A successful start invalidates any middle-button ownership token (the
    // mouse worker re-records its own token after this call returns).
    crate::mouse::clear_owned_session();
    let mut payload = payload;
    payload.microphone_device_id = if config.asr.microphone_device_id.is_empty() {
        None
    } else {
        Some(config.asr.microphone_device_id.clone())
    };
    payload.low_volume_mode = config.asr.low_volume_mode;
    payload.mic_keep_alive = config.asr.mic_keep_alive;
    // asrMode: 'streaming' routes AudioRecorder to PCM worklet (best for cloud ASR).
    payload.asr_mode = "streaming".into();
    crate::events::recorder_event(app, "start-recording", &payload);
    // Rust-side backstop for the 5-minute session cap (W4): the renderer arms
    // its own `setTimeout` cap too, but a lost renderer timer (or a dead
    // renderer) must never leave a recording running forever — the mouse
    // bounce-tolerance worst case depends on a cap existing. See
    // `spawn_session_time_watchdog`.
    spawn_session_time_watchdog(app, payload.session_id.clone());
    // Show the HUD and switch it to the recording state.
    overlay_show(app, false);
    // Show the bottom-center session capsule, unconditionally and
    // independently of the overlay's visibility (tray-hidden overlay must not
    // suppress it). Positioned once, at session start, on the cursor's
    // monitor — it never moves during the session (0.5.4 geometry invariant)
    // and never touches the overlay window's geometry (a hold gesture may be
    // live under the user's finger right now).
    session_show(app);
    crate::events::overlay_update(app, &serde_json::json!({ "status": "recording" }));
    serde_json::to_value(&payload).map_err(|e| e.to_string())
}

/// Rust-side watchdog for the maximum session duration ([`SESSION_MAX_DURATION_SECONDS`]).
///
/// The renderer arms a cap timer of its own (`SESSION_MAX_DURATION_SECONDS` in
/// `src/shared/constants.ts` via `setTimeout` in `AudioRecorder.tsx`) that ends
/// the session through `stopSession` — but a lost renderer timer (or a dead
/// renderer) would leave the recording running forever. This watchdog is the
/// second backstop for the same budget, so the two are dual fallbacks.
///
/// It runs the *same* stop pipeline the renderer's timer triggers
/// ([`stop_session_inner`]: transcribe -> refine/translate -> inject), not the
/// `cancel_session` path: `cancel` discards the buffered audio, so a watchdog
/// firing just before the renderer's timer would silently drop a legitimate
/// five-minute dictation that gets transcribed today. When the watchdog wins
/// the race, its `stop-recording` event makes the renderer clear its own cap
/// timer, so the two normally never both fire. Boundary: the watchdog only
/// *stops* the session; microphone teardown and UI cleanup remain the
/// renderer's job (via the `stop-recording` event) — Rust-side, the stop
/// pipeline already releases the buffered audio and invalidates the mouse
/// ownership token on its own.
fn spawn_session_time_watchdog<R: tauri::Runtime>(app: &AppHandle<R>, session_id: String) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(SESSION_MAX_DURATION_SECONDS)).await;
        if !session_past_time_limit(&handle, &session_id) {
            return;
        }
        log::warn!(
            "session {session_id} hit the {SESSION_MAX_DURATION_SECONDS}s time limit; stopping"
        );
        match stop_session_inner(&handle).await {
            Ok(_) => {}
            // A normal stop claimed the session between the check above and
            // the claim inside `stop_session_inner`: stay silent, exactly like
            // mouse.rs does for a stale middle-button release.
            Err(err) if err == ERR_NOT_RECORDING => {
                log::debug!("session watchdog: {session_id} already stopped");
            }
            // Real failure after the claim: same handling as
            // `stop_session_internal` — reset the state machine (never leave
            // status = Processing) and surface the error.
            Err(err) => {
                let state = handle.state::<AppState>();
                emit_session_error(&handle, &state, err);
            }
        }
    });
}

/// Whether the watched session is *the* session still recording and past its
/// deadline. Mirrors mouse.rs's ownership-token rule: id + status are checked
/// under the session lock, so a stopped, cancelled or replaced session is
/// never disturbed. The deadline re-check (`started_at`) additionally defeats
/// the theoretical `session-{now_ms}` id reuse if two sessions ever started in
/// the same millisecond: a fresh session is not past its own deadline.
fn session_past_time_limit<R: tauri::Runtime>(app: &AppHandle<R>, watched_id: &str) -> bool {
    let state = app.state::<AppState>();
    let session = match state.session.lock() {
        Ok(session) => session,
        Err(e) => {
            log::warn!("session time-limit check failed: {e}");
            return false;
        }
    };
    session.id == watched_id
        && session.status == SessionStatus::Recording
        && session_time_limit_reached(session.started_at, now_ms())
}

#[tauri::command]
pub fn get_config(state: State<AppState>) -> AppConfig {
    state.config.load_masked()
}

/// Result of `set_config`: the fully persisted (masked) config plus whether the
/// hotkey accelerators were rolled back because the new ones could not be
/// registered. On rollback the renderer must overwrite its hotkey state with
/// `config.hotkey` and clear the dirty flag, so the rejected value is never
/// re-sent (which would re-trigger the error toast on every autosave).
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetConfigResult {
    pub config: AppConfig,
    pub hotkey_rolled_back: bool,
}

#[tauri::command]
pub fn set_config(
    app: AppHandle,
    state: State<AppState>,
    config: Value,
) -> Result<SetConfigResult, String> {
    // Keep the previously working settings from a single load snapshot so
    // concurrent config writes cannot introduce TOCTOU drift between fields.
    let previous = state.config.load();
    let previous_hotkeys = previous.hotkey.clone();
    let previous_language = previous.app.language.clone();
    let previous_history_retention_days = previous.history.retention_days;
    let merged = state.config.merge(&config)?;
    // 历史保留天数变化：立即按新天数裁剪语音识别与 AI 动作（翻译/润色/解释）四类历史，
    // 若有记录被裁剪则广播对应刷新事件通知主窗历史页。
    if merged.history.retention_days != previous_history_retention_days {
        let days = merged.history.retention_days;
        match HistoryManager::prune_expired(days) {
            Ok(true) => crate::events::history_updated(&app),
            Ok(false) => {}
            Err(e) => log::warn!("history prune on retention change failed: {e}"),
        }
        match crate::history::ActionHistoryManager::prune_expired(days) {
            Ok(true) => crate::events::all_action_histories_updated(&app),
            Ok(false) => {}
            Err(e) => log::warn!("action history prune on retention change failed: {e}"),
        }
    }
    // Mouse middle-click push-to-talk takes effect immediately: the hook is
    // installed / removed on its own thread (mouse.rs), so this is a cheap,
    // thread-safe toggle rather than a rebind with rollback semantics.
    crate::mouse::set_middle_click_ptt(merged.mouse.middle_click_ptt);
    // 快速插入面板同理：侧键接管与剪贴板采集都是线程安全开关。
    crate::mouse::set_picker_side_buttons(merged.picker.enabled);
    crate::mouse::set_hub_side_buttons(merged.picker.hub_button_mask());
    crate::clipboard::set_enabled(merged.picker.clipboard_enabled);
    crate::clipboard::set_limit(merged.picker.clipboard_limit);
    crate::clipboard::apply_privacy_policy(
        merged.picker.clipboard_enabled,
        merged.picker.clipboard_filter_sensitive,
        &merged.picker.clipboard_custom_keywords,
        merged.picker.clipboard_clear_system_seconds,
        merged.picker.clipboard_ttl_minutes,
    );
    let mut hotkey_rolled_back = false;
    if let Err(err) = hotkey::rebind(&app, &merged.hotkey) {
        // Re-bind the previous accelerators so PTT keeps working, and restore
        // the stored hotkey config to match the active bindings.
        let _ = hotkey::rebind(&app, &previous_hotkeys);
        let _ = state.config.merge(&serde_json::json!({
            "hotkey": {
                "pttKey": previous_hotkeys.ptt_key,
                "toggleSettings": previous_hotkeys.toggle_settings,
                "translateKey": previous_hotkeys.translate_key,
            }
        }));
        hotkey_rolled_back = true;
        crate::events::session_error(
            &app,
            &serde_json::json!({ "message": format!("快捷键不受支持，已恢复为原设置：{err}") }),
        );
    }
    // 广播配置变更（脱敏）：后台录音窗据此即时启停麦克风保温管线、
    // 跟随麦克风设备切换，不等下一次会话才生效。
    let masked = state.config.load_masked();
    crate::events::config_updated(&app, &masked);
    // 语言偏好变化：先把 `state.language` 同步到新的 setting（zh/en 直接落定；
    // "system" 清空等待渲染层 navigator 解析后回推），再广播。否则 payload 里
    // 的 `resolved` 会是旧值，main.tsx 优先信 resolved 就会「切语言不生效」。
    if merged.app.language != previous_language {
        let setting = merged.app.language.clone();
        {
            let mut lang = state.language.lock().unwrap();
            *lang = if setting.starts_with("zh") {
                "zh".into()
            } else if setting.starts_with("en") {
                "en".into()
            } else {
                "system".into()
            };
        }
        {
            let lang = state.language.lock().unwrap().clone();
            if lang == "zh" || lang == "en" {
                crate::tray::set_menu_language(&lang);
            }
        }
        let _ = app.emit(
            "app-language-changed",
            serde_json::json!({
                "setting": setting,
                "resolved": state.language.lock().unwrap().clone(),
            }),
        );
    }
    Ok(SetConfigResult {
        config: masked,
        hotkey_rolled_back,
    })
}

/// Toggle the guard used by the settings hotkey recorder: while active, global
/// hotkey presses (PTT / translate) are ignored so recording a combination in
/// the settings UI cannot trigger an action. The renderer resets this on every
/// recorder exit path (commit, Esc, blur, unmount).
#[tauri::command]
pub fn set_hotkey_capture_active(state: State<AppState>, active: bool) {
    state.set_hotkey_capture_active(active);
}

#[tauri::command]
pub async fn test_refine_connection(
    state: State<'_, AppState>,
    config: Value,
) -> Result<llm::RefineConnectionResult, String> {
    if config.is_object() {
        // 只合并 llmRefine 段：载荷整体 merge 会夹带 app/asr/hotkey 等任意段，
        // 绕过 set_config 的热键 rebind / 回滚守卫。
        let section = config.get("llmRefine").unwrap_or(&config);
        if !section.is_object() {
            return Err("llmRefine config must be an object".into());
        }
        let payload = serde_json::json!({ "llmRefine": section.clone() });
        state.config.merge(&payload)?;
    }
    let merged = state.config.load();
    Ok(llm::test_connection(&merged.llm_refine).await)
}

#[tauri::command]
pub async fn connect_token_dance() -> Result<Value, String> {
    Err(
        "TokenDance browser authorization is not available in the Tauri build yet. Paste an API key manually."
            .into(),
    )
}

fn open_path(path: &PathBuf) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Language snapshot for the renderer (`LanguageSnapshot` in `shared/types.ts`).
/// `setting` is the persisted preference ("system" / "zh" / "en"); `resolved`
/// is the concrete language once known (renderer reports it via
/// [`report_resolved_language`], since only the WebView can resolve "system"
/// through `navigator.language`).
#[tauri::command]
pub fn get_app_language(state: State<AppState>) -> Value {
    let setting = {
        let from_config = state.config.load().app.language.clone();
        if from_config.is_empty() {
            "system".to_string()
        } else {
            from_config
        }
    };
    let resolved = {
        let lang = state.language.lock().unwrap().clone();
        if lang.starts_with("zh") || lang.starts_with("en") {
            lang
        } else if setting.starts_with("zh") {
            "zh".into()
        } else if setting.starts_with("en") {
            "en".into()
        } else {
            "system".into()
        }
    };
    let locale = if resolved.starts_with("zh") {
        "zh-CN"
    } else if resolved.starts_with("en") {
        "en-US"
    } else {
        ""
    };
    serde_json::json!({ "setting": setting, "resolved": resolved, "locale": locale })
}

/// Renderer reports the concrete language it resolved (the only side that can
/// resolve "system" via `navigator.language`). Feeds the tray menu wording
/// (`tray::set_menu_language`) and future `get_app_language` callers.
#[tauri::command]
pub fn report_resolved_language(state: State<AppState>, language: String) {
    let normalized = if language.starts_with("zh") {
        "zh"
    } else if language.starts_with("en") {
        "en"
    } else {
        return;
    };
    {
        let mut lang = state.language.lock().unwrap();
        if lang.as_str() == normalized {
            return;
        }
        *lang = normalized.to_string();
    }
    // `setup_tray` reads `state.language` for its initial wording, so an early
    // report before the tray exists is not lost.
    crate::tray::set_menu_language(normalized);
}

#[tauri::command]
pub fn set_app_language(
    app: AppHandle,
    state: State<AppState>,
    language: String,
) -> Result<(), String> {
    let cleaned: String = language
        .chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect();
    let setting = if cleaned.trim().is_empty() {
        "system".to_string()
    } else {
        cleaned.trim().to_string()
    };
    {
        let mut lang = state
            .language
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *lang = setting.clone();
    }
    state.config.merge(&serde_json::json!({
        "app": { "language": setting }
    }))?;
    let resolved = state
        .language
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let persisted = state.config.load().app.language;
    let _ = app.emit(
        "app-language-changed",
        serde_json::json!({
            "setting": persisted,
            "resolved": resolved,
        }),
    );
    Ok(())
}

#[tauri::command]
pub async fn get_history(
    state: State<'_, AppState>,
) -> Result<Vec<crate::history::HistoryItem>, String> {
    let retention_days = state.config.load().history.retention_days;
    tokio::task::spawn_blocking(move || HistoryManager::get_all_with_retention(retention_days))
        .await
        .map_err(|_| "读取语音识别历史任务异常中断。".to_string())
}

#[tauri::command]
pub async fn get_stats() -> Result<StatsStore, String> {
    tokio::task::spawn_blocking(StatsManager::get)
        .await
        .map_err(|_| "读取统计数据任务异常中断。".to_string())
}

#[tauri::command]
pub async fn clear_history() -> Result<(), String> {
    tokio::task::spawn_blocking(HistoryManager::clear)
        .await
        .unwrap_or_else(|_| Err("清空语音识别历史任务异常中断。".into()))
}

#[tauri::command]
pub async fn delete_history_item(id: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || HistoryManager::delete(&id))
        .await
        .unwrap_or_else(|_| Err("删除语音识别历史任务异常中断。".into()))
}

/// 读取指定类别（`translate` / `polish` / `explain`）的 AI 动作历史，按当前配置的保留天数裁剪。
#[tauri::command]
pub async fn get_action_history(
    state: State<'_, AppState>,
    kind: String,
) -> Result<Vec<crate::history::ActionHistoryItem>, String> {
    let kind = crate::history::ActionHistoryKind::parse(&kind)?;
    let retention_days = state.config.load().history.retention_days;
    tokio::task::spawn_blocking(move || {
        crate::history::ActionHistoryManager::get_by_kind(kind, retention_days)
    })
    .await
    .unwrap_or_else(|_| Err("读取历史记录任务异常中断。".into()))
}

/// 删除指定类别下的单条 AI 动作历史。
#[tauri::command]
pub async fn delete_action_history_item(kind: String, id: String) -> Result<bool, String> {
    let kind = crate::history::ActionHistoryKind::parse(&kind)?;
    tokio::task::spawn_blocking(move || crate::history::ActionHistoryManager::delete(kind, &id))
        .await
        .unwrap_or_else(|_| Err("删除历史记录任务异常中断。".into()))
}

/// 清空指定类别的 AI 动作历史（绝不影响其他类别）。
#[tauri::command]
pub async fn clear_action_history(kind: String) -> Result<(), String> {
    let kind = crate::history::ActionHistoryKind::parse(&kind)?;
    tokio::task::spawn_blocking(move || crate::history::ActionHistoryManager::clear_kind(kind))
        .await
        .unwrap_or_else(|_| Err("清空历史记录任务异常中断。".into()))
}

#[tauri::command]
pub fn start_session(app: AppHandle) -> Result<Value, String> {
    start_session_internal(&app)
}

#[tauri::command]
pub async fn stop_session(app: AppHandle) -> Result<String, String> {
    stop_session_internal(&app).await
}

#[tauri::command]
pub fn cancel_session(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    // Cancelling ends the session: middle-button ownership goes with it.
    crate::mouse::clear_owned_session();
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    session.cancel();
    crate::events::recorder_event(&app, "stop-recording", &session.id);
    drop(session);
    // Cancelled sessions go straight back to standby; the capsule stays up.
    overlay_emit_idle(&app);
    Ok(())
}

#[tauri::command]
pub fn get_session_status(state: State<AppState>) -> String {
    state
        .session
        .lock()
        .map(|s| s.status_name())
        .unwrap_or_else(|_| "error".into())
}

#[tauri::command]
pub fn send_audio_chunk(state: State<AppState>, payload: AudioChunkPayload) -> Result<(), String> {
    if payload.chunk_index > 10_000 || payload.mime_type.len() > 128 {
        return Err("Invalid audio chunk".into());
    }
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    let _ = session.push_chunk(payload);
    Ok(())
}

#[tauri::command]
pub fn send_streaming_audio_frame(
    state: State<AppState>,
    payload: StreamingAudioFramePayload,
) -> Result<(), String> {
    if payload.buffer.is_empty() || payload.buffer.len() > 1024 * 1024 {
        return Err("Invalid streaming frame".into());
    }
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    if !session.push_streaming_frame(payload) {
        return Err("Rejected streaming frame".into());
    }
    Ok(())
}

#[tauri::command]
pub fn send_streaming_audio_end(
    app: AppHandle,
    state: State<AppState>,
    payload: StreamingAudioEndPayload,
) -> Result<(), String> {
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    if !session.finish_streaming(payload) {
        return Err("Rejected streaming end".into());
    }
    crate::events::recorder_event(&app, "streaming-final", &session.id);
    Ok(())
}

#[tauri::command]
pub fn send_error(app: AppHandle, state: State<AppState>, error: String) -> Result<(), String> {
    // Same channel shape and reset semantics as other failure paths. The
    // renderer-supplied message is capped (0.15 audit MEDIUM): no unbounded
    // payload into the log / HUD event channel.
    let error: String = error.chars().take(1024).collect();
    emit_session_error(&app, &state, error);
    Ok(())
}

#[tauri::command]
pub fn send_audio_level(app: AppHandle, level: f32) {
    crate::events::audio_level(&app, level);
}

#[tauri::command]
pub async fn check_for_updates() -> UpdateInfo {
    updater::check_for_updates().await
}

#[tauri::command]
pub fn get_update_status() -> Option<UpdateInfo> {
    None
}

#[tauri::command]
pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub fn open_external(url: String) -> Result<(), String> {
    let safe = updater::sanitize_external_url(&url)?;
    open_path(&PathBuf::from(safe))
}

#[tauri::command]
pub fn get_log_tail() -> Result<String, String> {
    let dir = crate::config::log_dir();
    let path = dir.join("voice-key.log");
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).to_string();
            let tail: String = text
                .chars()
                .rev()
                .take(200_000)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            Ok(tail)
        }
        Err(_) => Ok(String::new()),
    }
}

#[tauri::command]
pub fn open_log_folder() -> Result<(), String> {
    let dir = crate::config::log_dir();
    open_path(&dir)
}

/// Snapshot of where the app stores its data, plus what the settings switch
/// button offers. The root is resolved once per process (see
/// `config::resolved_root`), so a switch only shows up after a restart.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    /// Which root this process is using.
    kind: StorageRoot,
    /// Absolute path of the active data root.
    root: String,
    /// The root the switch button would migrate to (the other one).
    target: StorageRoot,
    /// Directory containing the executable, or `""` when it is unknown.
    exe_dir: String,
}

#[tauri::command]
pub fn get_storage_status() -> StorageStatus {
    let kind = crate::config::storage_root_kind();
    StorageStatus {
        kind,
        root: crate::config::config_dir().display().to_string(),
        target: kind.toggled(),
        exe_dir: crate::config::exe_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_default(),
    }
}

/// Migrate the data root to `target` (copy + verify + marker gate, with
/// rollback on failure — see `config::switch_storage_root`). Takes effect on
/// the next launch; the renderer prompts a restart.
#[tauri::command]
pub fn switch_storage_root(window: WebviewWindow, target: StorageRoot) -> Result<(), String> {
    only_main_window(&window, "Storage location change")?;
    crate::config::switch_storage_root(target)
}

/// Append one line to `voice-key.log` — the app's user-facing log file.
///
/// **Level threshold is WARN.** Only `warn` / `error` entries are written;
/// `debug` / `info` (and anything unrecognized) are dropped here so the file
/// cannot grow on routine chatter no matter what a caller sends. The renderer
/// logger mirrors the same threshold, but this sink is the authoritative gate.
/// Window-operation traces (`windowing::trace`, a separate `[win]` channel) stay
/// opt-in via `VOICEKEY_TRACE=1`.
///
/// The payload is untrusted renderer input, so the message is sanitized at the
/// boundary: capped in length, control characters dropped (line breaks escaped),
/// and `sk-…` style API keys redacted so no secret can land in the file even if
/// a future caller logs one by mistake.
#[tauri::command]
pub fn log(entry: Value) -> Result<(), String> {
    // Gate first: sub-WARN entries must cost nothing (no dir create, no I/O).
    let level = entry
        .get("level")
        .and_then(|v| v.as_str())
        .unwrap_or("info");
    if !matches!(level, "warn" | "error") {
        return Ok(());
    }
    let message = sanitize_log_message(entry.get("message").and_then(|v| v.as_str()).unwrap_or(""));
    let dir = crate::config::log_dir();
    let path = dir.join("voice-key.log");
    let line = format!(
        "{} [{level}] {message}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f")
    );
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())
}

/// Boundary sanitization for log messages: cap length, escape line breaks,
/// drop other control characters (incl. ANSI escape fragments), redact
/// `sk-…` API-key-shaped tokens.
fn sanitize_log_message(message: &str) -> String {
    const MAX_LOG_MESSAGE_CHARS: usize = 4096;
    let mut out = String::with_capacity(message.len().min(MAX_LOG_MESSAGE_CHARS));
    for ch in message.chars().take(MAX_LOG_MESSAGE_CHARS) {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    redact_api_key_tokens(&out)
}

/// Mask API-key-shaped tokens at token boundaries (e.g. `sk-c2e5…` → `sk-***`).
/// Covers the common provider key prefixes; the boundary check keeps ordinary
/// words like `task-…` intact.
fn redact_api_key_tokens(text: &str) -> String {
    const KEY_PREFIXES: [&str; 13] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AIza",
        "AKIA",
        "ASIA",
        "xoxb-",
        "xoxp-",
        "hf_",
    ];
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let at_token_start = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
        let matched = at_token_start.then(|| {
            KEY_PREFIXES.iter().find(|prefix| {
                prefix
                    .chars()
                    .eq(chars[i..].iter().copied().take(prefix.len()))
            })
        });
        if let Some(Some(prefix)) = matched {
            out.push_str(prefix);
            out.push_str("***");
            i += prefix.chars().count();
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '-' || chars[i] == '_')
            {
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[tauri::command]
pub fn get_linux_integration_status() -> platform::LinuxIntegrationStatus {
    platform::linux_integration_status()
}

#[tauri::command]
pub fn install_linux_integration() -> platform::LinuxIntegrationStatus {
    platform::install_linux_integration()
}

#[tauri::command]
pub fn remove_linux_integration() -> platform::LinuxIntegrationStatus {
    platform::remove_linux_integration()
}

/// Legacy raw cursor-events toggle. The capsule windows' flag is owned by the
/// hover-passthrough mechanism (`mouse.rs`) since 0.5.15 — the renderer no
/// longer calls this for them — but the command stays for compatibility and
/// mirrors the applied value into the mechanism's flip de-dup state, so a
/// stray call can never leave that bookkeeping stale and swallow a later flip.
#[tauri::command]
pub fn set_ignore_mouse_events(window: WebviewWindow, ignore: bool) -> Result<(), String> {
    if let Some(kind) = crate::mouse::CapsuleKind::from_label(window.label()) {
        crate::mouse::sync_ignore_state(kind, ignore);
    }
    window
        .set_ignore_cursor_events(ignore)
        .map_err(|e| e.to_string())
}

/// Renderer-reported visible-capsule rect for the hover-passthrough hit test
/// (`src/lib/tauri-api.ts`): invoke name `set_overlay_hit_rect`, argument
/// `rect: { x, y, width, height } | null`, all **logical px relative to the
/// invoking window's client origin** (`getBoundingClientRect` coordinates).
/// `null` clears the capsule ("it is gone": the window goes fully
/// pass-through). Only the `overlay` and `session` windows may call it — the
/// label selects which capsule's state is written, so a misrouted call can
/// never touch the other capsule.
#[derive(serde::Deserialize)]
pub struct HitRectPayload {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// Validate + clamp a renderer-reported capsule rect and convert it to the
/// **physical**, window-relative px `mouse.rs` tests against.
///
/// The invoke boundary is untrusted (`HUD.tsx` measures a DOM rect, but any
/// window may invoke this), so: every field must be finite, the area must be
/// positive, and the rect is intersected with the window (the capsule lives
/// inside it) before the physical conversion rounds **outward**
/// (floor origin / ceil size) — the tested rect must never under-cover the DOM
/// hit zone or edge presses would leak through to the app below (0.5.1).
/// `None` = nothing usable (the caller reports an error rather than clearing
/// an existing rect).
fn clamped_hit_rect(
    rect: &HitRectPayload,
    window_logical: (f64, f64),
    scale: f64,
) -> Option<crate::mouse::HitRect> {
    if !(rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && scale.is_finite()
        && scale > 0.0)
    {
        return None;
    }
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    let (win_w, win_h) = window_logical;
    let x0 = rect.x.clamp(0.0, win_w);
    let y0 = rect.y.clamp(0.0, win_h);
    let x1 = (rect.x + rect.width).clamp(0.0, win_w);
    let y1 = (rect.y + rect.height).clamp(0.0, win_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(crate::mouse::HitRect {
        x: (x0 * scale).floor() as i32,
        y: (y0 * scale).floor() as i32,
        w: ((x1 - x0) * scale).ceil().max(1.0) as i32,
        h: ((y1 - y0) * scale).ceil().max(1.0) as i32,
    })
}

/// Which capsule a hover-passthrough command belongs to. Anything but the two
/// capsule windows is rejected: invoke callers are untrusted and the settings
/// window must never be able to grab (or pass through) capsule state.
fn capsule_kind(window: &WebviewWindow) -> Result<crate::mouse::CapsuleKind, String> {
    crate::mouse::CapsuleKind::from_label(window.label())
        .ok_or_else(|| format!("{} is not a capsule window", window.label()))
}

/// Push the visible-capsule rect (or clear it) into the hover-passthrough hit
/// test. See [`HitRectPayload`] for the contract; the payload is clamped and
/// converted here (logical → physical, window-relative) before it reaches
/// `mouse.rs`, and the window `hwnd` is refreshed so the hook's hit test keeps
/// working after a window rebuild.
#[tauri::command]
pub fn set_overlay_hit_rect(
    window: WebviewWindow,
    rect: Option<HitRectPayload>,
) -> Result<(), String> {
    let kind = capsule_kind(&window)?;
    // The OS-reported scale factor backs a `clamp` below (which panics on a
    // NaN bound), so treat a pathological value as 1.0 before anything uses it.
    let scale = window.scale_factor().unwrap_or(1.0);
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let window_logical = window
        .inner_size()
        .map(|size| (size.width as f64 / scale, size.height as f64 / scale))
        .unwrap_or(OVERLAY_FALLBACK_SIZE);
    let hit = rect
        .as_ref()
        .and_then(|r| clamped_hit_rect(r, window_logical, scale));
    if rect.is_some() && hit.is_none() {
        // A malformed rect is a renderer bug, not a clear: refuse loudly
        // instead of silently pass-through-ing a visible capsule.
        return Err("Invalid capsule hit rect".into());
    }
    let hwnd = crate::windowing::window_hwnd(&window);
    crate::mouse::register_capsule_window(kind, hwnd);
    crate::mouse::set_capsule_hit_rect(kind, hit);
    Ok(())
}

/// Renderer interaction lock for the hover-passthrough mechanism: while
/// `grabbed` (a pointer gesture or recording is in flight), the capsule window
/// stays interactive no matter where the cursor is — a hover flip mid-press
/// would otherwise tear the gesture in half. Released when the gesture state
/// machine returns to idle.
#[tauri::command]
pub fn set_overlay_hover_grab(window: WebviewWindow, grabbed: bool) -> Result<(), String> {
    let kind = capsule_kind(&window)?;
    crate::mouse::set_capsule_grab(kind, grabbed);
    Ok(())
}

/// Resize the HUD overlay capsule (logical px) and keep it anchored to its
/// persisted drag position (or bottom-centered when none is stored).
///
/// Renderer contract (`src/lib/tauri-api.ts`): invoke name `set_overlay_size`,
/// arguments `{ width, height }`. The command always targets the `overlay`
/// window regardless of which window invoked it, so a misrouted call can never
/// resize the settings window. Both values are clamped to
/// [`OVERLAY_MIN_SIZE`]..=[`OVERLAY_MAX_SIZE`] before use; no lower value is
/// rejected loudly — the caller simply gets the clamped result.
#[tauri::command]
pub fn set_overlay_size(window: WebviewWindow, width: u32, height: u32) -> Result<(), String> {
    let app = window.app_handle();
    let win = app
        .get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL)
        .ok_or_else(|| "Overlay window is unavailable".to_string())?;
    let width = width.clamp(OVERLAY_MIN_SIZE.0, OVERLAY_MAX_SIZE.0);
    let height = height.clamp(OVERLAY_MIN_SIZE.1, OVERLAY_MAX_SIZE.1);
    // Logical size: the capsule is laid out in logical px everywhere else
    // (`OverlayFrame` derives its physical size per monitor).
    win.set_size(LogicalSize::new(width as f64, height as f64))
        .map_err(|e| e.to_string())?;
    // Re-anchor after resizing so the capsule keeps the user's dragged spot
    // (or the bottom-center default) instead of springing back on resize.
    position_overlay(app, &win);
    Ok(())
}

/// Config patch for a real drop: the landed position **and** the docked edge
/// written together, so a restart restores both where the capsule sits and
/// which shape (compact / expanded) the renderer draws there.
fn overlay_position_patch(pos: (f64, f64), edge: Option<&'static str>) -> serde_json::Value {
    serde_json::json!({
        "app": {
            "overlayPosition": { "x": pos.0, "y": pos.1 },
            "overlayDocked": edge,
        }
    })
}

/// Config patch for the reset path (double-click / `null` coordinate): both
/// the persisted position and the dock state are cleared.
fn overlay_reset_patch() -> serde_json::Value {
    serde_json::json!({
        "app": { "overlayPosition": null, "overlayDocked": null }
    })
}

/// Persist the HUD capsule's dragged position (or reset it to the default).
///
/// Renderer contract (`src/lib/tauri-api.ts`): invoke name
/// `set_overlay_position`, arguments `{ x, y }` in **physical pixels** taken
/// straight from the overlay window's `outerPosition()` when the drag ends,
/// plus an optional `capsule: { width, height }` in **logical** px — the
/// visible capsule's measured DOM size. Passing `null` for either coordinate
/// is the reset path: the persisted position is cleared and the capsule
/// returns to the bottom-center default.
///
/// **Return value** (`Result<Option<String>, String>` → JSON `string | null`,
/// backwards compatible: older callers ignore it): `Some(edge)` with
/// `"left" | "right" | "top" | "bottom"` when the drop snapped to that
/// work-area edge (docked), `None` when the drop only got clamped (more than
/// [`OVERLAY_SNAP_THRESHOLD`] clear of every edge) **and** for the reset path. The renderer maps
/// it onto the compact idle capsule: docked → icon only, otherwise the full
/// "hold to talk" capsule. The same decision is persisted as
/// `app.overlayDocked` (see [`overlay_position_patch`]) so the compact shape
/// survives a restart.
///
/// The dropped position is snapped to the nearest edge of the owning
/// monitor's work area, clamped into that work area, applied to the window and
/// persisted to `app.overlayPosition`. With `capsule`, snapping docks the
/// capsule **half-hidden** (drawer style: its center line lands on the
/// work-area edge — half embedded in the screen edge, half visible; see
/// [`snap_overlay_position`]); without it (legacy / malformed) the window
/// frame snaps [`OVERLAY_EDGE_GAP`] from the edge as before. A drop whose
/// capsule is more than [`OVERLAY_SNAP_THRESHOLD`] clear of every edge is not
/// snapped — only clamped (by the capsule center, so a half-hidden position is
/// legal) and persisted where it landed; touching or crossing an edge always
/// docks (signed distance test, see [`snap_overlay_position`]).
#[tauri::command]
pub fn set_overlay_position(
    window: WebviewWindow,
    x: Option<f64>,
    y: Option<f64>,
    capsule: Option<serde_json::Value>,
) -> Result<Option<String>, String> {
    let app = window.app_handle();
    let win = app
        .get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL)
        .ok_or_else(|| "Overlay window is unavailable".to_string())?;
    let state = app.state::<AppState>();
    // Malformed capsule data is silently ignored (legacy window-frame snap);
    // it must never fail the command or panic.
    let capsule = capsule_dims(&capsule);
    let docked = match (x, y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => {
            let placed = place_overlay_snapped(app, &win, x, y, capsule)
                .ok_or_else(|| "Unable to resolve the target monitor".to_string())?;
            state
                .config
                .merge(&overlay_position_patch(placed.pos, placed.edge))?;
            placed.edge
        }
        (Some(_), Some(_)) => return Err("Invalid overlay position".into()),
        // Reset: clear the persisted position (and dock state) and fall back
        // to the default — the reset path never docks, so it always reports
        // `None` (expanded standby capsule).
        _ => {
            state.config.merge(&overlay_reset_patch())?;
            position_overlay_bottom_center(app, &win);
            None
        }
    };
    Ok(docked.map(str::to_string))
}

/// Show the main window at the settings page, rebuilding it on demand if the
/// delayed destroy already reclaimed it (`windowing::ensure_main_window`).
///
/// `async` on purpose: on Windows, creating a webview window from a
/// synchronous IPC handler deadlocks (WebView2 reentrancy, wry#583), so the
/// window work runs on the async runtime / a worker thread instead.
#[tauri::command]
pub async fn show_settings_window(app: AppHandle) -> Result<(), String> {
    crate::windowing::open_main_window(&app, "/settings");
    Ok(())
}

#[tauri::command]
pub async fn refine_text(state: State<'_, AppState>, text: String) -> Result<String, String> {
    // 命令边界不可信：超出上限的负载不进付费 LLM 端点（0.15 审计 MEDIUM）。
    if text.len() > MAX_LLM_INPUT_BYTES {
        return Err("文本过长，无法润色。".into());
    }
    let config = state.config.load();
    llm::refine_text(&text, &config.llm_refine, &config.asr.hotwords).await
}

#[tauri::command]
pub async fn translate_text(
    state: State<'_, AppState>,
    text: String,
    target_language: String,
) -> Result<String, String> {
    if text.len() > MAX_LLM_INPUT_BYTES {
        return Err("文本过长，无法翻译。".into());
    }
    let config = state.config.load();
    llm::translate_text(&text, &target_language, &config.llm_refine).await
}

// ---------------------------------------------------------------------------
// Selection quick-action hub (right-click on the resident capsule)
// ---------------------------------------------------------------------------

/// 右键胶囊入口：toggle 打开 / 收起选区 hub，打开时捕获当前选区。
/// `center_x` / `center_y` = 可见胶囊中心（**物理像素**，渲染层测量）；
/// 缺失或非有限时回退 overlay 窗口中心（invoke 边界不可信）。
/// 胶囊锚点：贴边半环跟随胶囊吸附边（[`crate::hub::HubAnchor::Capsule`]）。
#[tauri::command]
pub async fn open_selection_hub(
    app: AppHandle,
    center_x: Option<f64>,
    center_y: Option<f64>,
) -> Result<(), String> {
    let center = match (center_x, center_y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((x, y)),
        _ => None,
    };
    crate::hub::open_hub(&app, center, crate::hub::HubAnchor::Capsule).await;
    Ok(())
}

/// 收起 hub（结果卡片关闭按钮 / 背景点击）。幂等。
#[tauri::command]
pub async fn close_selection_hub(app: AppHandle) -> Result<(), String> {
    crate::hub::close_hub(&app);
    Ok(())
}

/// hub 渲染层确认当前载荷已绘制完成，唤醒隐藏待显示的 hub 窗口直接 show。
#[tauri::command]
pub fn hub_ready(token: u64) {
    crate::hub::ack_ready(token);
}

/// hub 渲染层挂载兜底拉取当前状态（消除冷启动重建窗口时的首包竞态）。
#[tauri::command]
pub fn get_hub_state() -> Value {
    crate::hub::current_payload()
}

/// hub 动作点击：`action` ∈ `translate` / `polish` / `explain`（非法值报错）。
/// 校验通过后立刻关闭 Hub 圆环，并在独立结果浮窗中后台执行 LLM 交互。
///
/// 必须为 `async fn`：同步命令会在主 UI 线程的 WebView2 COM 回调内直接执行，
/// 既无 Tokio 运行时上下文（`tokio::spawn` 会跨 FFI panic 崩溃），也会触碰
/// wry#583 窗口创建重入限制。
#[tauri::command]
pub async fn run_selection_hub_action(
    app: AppHandle,
    action: String,
    target_language: Option<String>,
) -> Result<(), String> {
    crate::hub::run_hub_action(&app, &action, target_language)
}

/// 结果浮窗「复制」：把文本写入系统剪贴板（带真实窗口 HWND + 读回校验），
/// 同时取消旧敏感清空倒计时并记入「最近剪贴板」。用户显式复制，**不**还原旧剪贴板。
#[tauri::command]
pub async fn copy_text(text: String) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }
    // 命令边界不可信：与 LLM 入参同一量级的护栏，防无限负载撑爆剪贴板。
    if text.len() > MAX_LLM_INPUT_BYTES {
        return Err("文本过长，无法复制。".into());
    }
    tokio::task::spawn_blocking(move || crate::clipboard::write_explicit_clipboard_text(&text))
        .await
        .unwrap_or_else(|_| Err("复制任务异常中断。".into()))
}

// ---------------------------------------------------------------------------
// Selection result floating popup (`result` window)
// ---------------------------------------------------------------------------

/// 结果浮窗挂载兜底拉取当前状态（消除首包事件先于监听器到达的竞态）。
#[tauri::command]
pub fn get_result_state() -> Value {
    crate::result_popup::current_payload()
}

/// 用户主动关闭结果浮窗（「关闭」按钮 / 右上角 `×` / 持焦按 `Esc`）。
/// 失焦与外部点击**绝不**调用此命令。
#[tauri::command]
pub async fn close_result_popup(app: AppHandle, job_id: Option<u64>) -> Result<(), String> {
    crate::result_popup::close_result(&app, job_id);
    Ok(())
}

/// 用户点击紧凑处理胶囊的 `×` 或顶栏后台转圈的取消按钮：
/// 若浮窗正展示旧结果且后台跑着新任务，仅取消新任务保留旧结果；否则关闭浮窗。
#[tauri::command]
pub async fn cancel_result_job(app: AppHandle, job_id: u64) -> Result<(), String> {
    crate::result_popup::cancel_job(&app, job_id);
    Ok(())
}

/// 结果浮窗内点击「插入 / 替换」：先稳写剪贴板，再还焦原应用注入（浮窗保持打开不丢数据）。
#[tauri::command]
pub async fn insert_result_content(app: AppHandle, job_id: u64) -> Result<String, String> {
    crate::result_popup::insert_result(&app, job_id).await
}

/// 记录用户手动拖动过结果浮窗位置，后续新结果沿用用户摆放的位置。
#[tauri::command]
pub async fn mark_result_user_moved(app: AppHandle) {
    crate::result_popup::mark_user_moved(&app);
}

// ---------------------------------------------------------------------------
// 快速插入面板（鼠标侧键 X1/X2）
// ---------------------------------------------------------------------------

/// 面板数据：落点 + 常用词 + 最近剪贴板。面板首开有「事件先于监听器」的
/// 竞态（`picker-update` 可能在 React 挂载前发出），渲染层挂载时拉一份兜底。
#[tauri::command]
pub fn get_picker_data() -> Value {
    crate::picker::current_payload(None)
}

/// 收起面板（Esc / 点选后由渲染层调用；点外收起走 `mouse.rs` 钩子）。
/// 改 `async` 避免 `restore_focus_if_picker` 里的 Win32 短等待阻塞主 UI 线程。
#[tauri::command]
pub async fn close_picker_panel(app: AppHandle) -> Result<(), String> {
    let _ = tokio::task::spawn_blocking(move || {
        crate::picker::close_picker(&app);
    })
    .await;
    Ok(())
}

/// 渲染层已完成新代际面板数据渲染与布局测量：通知等待中的 `open_picker` 立即
/// `show()`，并短等 `show()` 完成后返回，确保前端入场淡入严格从窗口可见起播。
#[tauri::command]
pub fn picker_ready(gen: u64) -> Result<(), String> {
    crate::picker::ack_ready(gen);
    Ok(())
}

/// 拖拽面板右缘把手调宽（逻辑 px）。命令总是作用于 `picker` 窗口本身，
/// 与 [`set_overlay_size`] 同一纪律——误路由的调用改不到别的窗口。
/// 宽度在 [`crate::picker::resize_picker_width`] 夹取（240–720 且不顶出
/// 工作区右缘），返回实际生效值。`persist = true`（拖拽结束）把宽度落盘到
/// `picker.panelWidth`——只夹 240–720，**不掺工作区临时限宽**（贴屏边拖宽
/// 被限住是当场几何限制，不该污染记忆值，下次开在空旷处仍是用户要的宽）；
/// 拖拽过程中传 `false` 只调形不写盘。
///
/// Renderer contract (`src/lib/tauri-api.ts`): invoke name `set_picker_width`,
/// arguments `{ width, persist }`.
#[tauri::command]
pub fn set_picker_width(window: WebviewWindow, width: f64, persist: bool) -> Result<f64, String> {
    if !width.is_finite() {
        return Err("Invalid picker width".into());
    }
    let app = window.app_handle();
    let applied = crate::picker::resize_picker_width(app, width);
    if persist {
        let state = app.state::<AppState>();
        state.config.merge(&serde_json::json!({
            "picker": { "panelWidth": crate::config::clamp_panel_width(width) }
        }))?;
    }
    Ok(applied)
}

/// 点选条目注入到当前光标（按 `inject.mode` 分派，设计 2.2）。注入前把
/// 焦点还给先前应用——面板是可聚焦窗口，不还焦点的话 Ctrl/V 会打进面板
/// 自己。成功（含「只写剪贴板」的 `Copied`）收起面板；`Copied` 另发
/// `inject-fallback` 让 HUD 提示手动粘贴。失败保持打开可重试——失败提示
/// 由**面板自己的 toast** 承担（「文本已复制到剪贴板，可手动粘贴」），不
/// 再回声到 HUD `inject-fallback`，两处同时弹会重复吵。
///
/// 全程代际守卫（`picker.rs` 的 `PickerSession`）：插入延迟期间用户若
/// 「点外收起 → 侧键重开」，本次还焦 / 收尾不碰新一代的面板与前台快照。
#[tauri::command]
pub async fn picker_insert(app: AppHandle, text: String) -> Result<(), String> {
    // 命令边界不可信：形状校验 + 尺寸上限（剪贴板条目上限同一口径）。
    if text.trim().is_empty() {
        return Err("插入内容为空。".to_string());
    }
    if text.len() > 10 * 1024 {
        return Err("插入内容过长。".to_string());
    }
    let gen = crate::picker::current_generation();
    if !crate::picker::begin_insert(gen) {
        return Ok(());
    }
    let restored = tokio::task::spawn_blocking(move || crate::picker::restore_foreground_if(gen))
        .await
        .unwrap_or(false);
    if !restored {
        crate::picker::cancel_insert(gen);
        if crate::picker::current_generation() != gen {
            return Ok(());
        }
        return Err("无法切回目标窗口，请重试。".to_string());
    }
    // 等目标应用异步处理 WM_ACTIVATE 并恢复内部输入框焦点后再切穿透并注入。
    tokio::time::sleep(std::time::Duration::from_millis(45)).await;
    if crate::picker::current_generation() != gen {
        return Ok(());
    }
    // 确认代际仍匹配后立即切鼠标穿透，注入期间的新点击直达目标应用；若注入失败再恢复可重试。
    if let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) {
        let _ = window.set_ignore_cursor_events(true);
    }
    let inject_mode = app.state::<AppState>().config.load().inject.mode;
    let outcome =
        tokio::task::spawn_blocking(move || inject::inject_text_with_mode(&text, &inject_mode))
            .await
            .unwrap_or_else(|_| Err("注入任务异常中断。".to_string()));
    match outcome {
        Ok(inject::InjectOutcome::Injected) => {}
        Ok(inject::InjectOutcome::Copied) => {
            crate::events::inject_fallback(&app, &serde_json::json!({ "reason": "copied" }));
        }
        Err(e) => {
            crate::picker::cancel_insert(gen);
            if crate::picker::current_generation() == gen {
                if let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL)
                {
                    let _ = window.set_ignore_cursor_events(false);
                }
            }
            // 失败不收起面板（可重试）；日志只记原因，不记内容。
            log::warn!("picker: inject failed: {e}");
            return Err(e);
        }
    }
    crate::picker::close_generation(&app, Some(gen));
    Ok(())
}

/// 从速插面板插入一条图片剪贴板历史：写回剪贴板 + 平台粘贴键（图片只能走
/// 剪贴板粘贴，`inject.mode` 的逐字键入不适用）。键形状在 `clipboard.rs`
/// 校验（防路径穿越）。失败契约同文本注入：图片尽力留在剪贴板可手动粘贴。
/// 全程代际守卫（同 [`picker_insert`]）。
#[tauri::command]
pub async fn picker_insert_image(app: AppHandle, key: String) -> Result<(), String> {
    let img = tokio::task::spawn_blocking(move || crate::clipboard::load_entry_image(&key))
        .await
        .unwrap_or_else(|_| Err("读取剪贴板图片异常中断。".to_string()))?;
    let gen = crate::picker::current_generation();
    if !crate::picker::begin_insert(gen) {
        return Ok(());
    }
    let restored = tokio::task::spawn_blocking(move || crate::picker::restore_foreground_if(gen))
        .await
        .unwrap_or(false);
    if !restored {
        crate::picker::cancel_insert(gen);
        if crate::picker::current_generation() != gen {
            return Ok(());
        }
        return Err("无法切回目标窗口，请重试。".to_string());
    }
    // 等目标应用异步处理 WM_ACTIVATE 并恢复内部输入框焦点后再切穿透并粘贴。
    tokio::time::sleep(std::time::Duration::from_millis(45)).await;
    if crate::picker::current_generation() != gen {
        return Ok(());
    }
    if let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) {
        let _ = window.set_ignore_cursor_events(true);
    }
    let outcome = tokio::task::spawn_blocking(move || inject::paste_image(&img))
        .await
        .unwrap_or_else(|_| Err("粘贴任务异常中断。".to_string()));
    if let Err(e) = outcome {
        crate::picker::cancel_insert(gen);
        if crate::picker::current_generation() == gen {
            if let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) {
                let _ = window.set_ignore_cursor_events(false);
            }
        }
        // 失败不收起面板（可重试）；日志只记原因，不记内容。
        log::warn!("picker: image inject failed: {e}");
        return Err(e);
    }
    crate::picker::close_generation(&app, Some(gen));
    Ok(())
}

/// 设置页拉取「从历史学到的常用词候选」（`picker.learnSnippets` 关着则空）。
#[tauri::command]
pub fn get_snippet_candidates(state: State<AppState>) -> Vec<String> {
    let existing = state.config.load().picker.user_snippets;
    crate::picker::learned_candidates(&existing)
}

/// 人工确认一条候选 → 进 `picker.userSnippets`，返回更新后的常用词列表。
#[tauri::command]
pub fn confirm_snippet_candidate(
    state: State<AppState>,
    text: String,
) -> Result<Vec<String>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("常用词不能为空。".to_string());
    }
    if trimmed.chars().count() > 256 {
        return Err("常用词最多 256 个字符。".to_string());
    }
    let entry = trimmed.to_string();
    state.config.update_user_snippets(move |list| {
        if list.iter().any(|t| t == &entry) {
            return Ok(());
        }
        if list.len() >= 100 {
            return Err("常用词最多 100 条。".to_string());
        }
        list.push(entry);
        Ok(())
    })
}

/// 一键清空最近剪贴板（隐私开关的一半）。面板开着时刷新列表——清空后
/// 面板不应继续显示旧条目。
#[tauri::command]
pub fn clear_clipboard_history(app: AppHandle) -> Result<(), String> {
    crate::clipboard::clear()?;
    if crate::picker::is_open() {
        crate::events::picker_update(&app, &crate::picker::current_payload(None));
    }
    Ok(())
}

/// 删除单条剪贴板历史（按条目键定位：文本条目键即正文、图片 / 双载荷条目
/// 键即文件名，采集去重同一口径）。面板开着时刷新列表。
#[tauri::command]
pub fn delete_clipboard_entry(app: AppHandle, key: String) -> Result<(), String> {
    crate::clipboard::remove_entry(&key)?;
    if crate::picker::is_open() {
        crate::events::picker_update(&app, &crate::picker::current_payload(None));
    }
    Ok(())
}

/// 固定一条剪贴板到常用词——**移动**语义：进常用词后从剪贴板历史移除
/// （产品定稿 0.11）。校验纪律同 [`confirm_snippet_candidate`]（1–256 字符、
/// 去重、上限 100 条）；常用词先落、剪贴板后删，第二步失败（文件 I/O）只
/// 记日志不报错——固定的目标（进常用词）已达成，残留的剪贴板条目面板里
/// 仍可见可删，不会凭空消失。`key` = 条目寻址键（文本 = 正文、图片 /
/// 双载荷 = 文件名）；缺省回退 `text`（纯文本条目两者同值）。返回更新后
/// 的常用词列表。
#[tauri::command]
pub fn pin_clipboard_entry(
    app: AppHandle,
    state: State<AppState>,
    text: String,
    key: Option<String>,
) -> Result<Vec<String>, String> {
    // 图片条目不能变文本常用词（其键形如 `<32 hex>.png`）；面板已不给图片
    // 出「固定」按钮，这里兜 invoke 边界。
    if crate::clipboard::is_valid_image_key(&text) {
        return Err("图片条目不能固定为常用词。".to_string());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("常用词不能为空。".to_string());
    }
    if trimmed.chars().count() > 256 {
        return Err("常用词最多 256 个字符。".to_string());
    }
    let entry = trimmed.to_string();
    let list = state.config.update_user_snippets(move |list| {
        if list.iter().any(|t| t == &entry) {
            return Ok(());
        }
        if list.len() >= 100 {
            return Err("常用词最多 100 条。".to_string());
        }
        list.push(entry);
        Ok(())
    })?;
    // 剪贴板条目按条目键存取（文本 = 原文不 trim，图片 / 双载荷 = 文件名），
    // 删除同键匹配。
    let remove_key = key.as_deref().unwrap_or(&text);
    if let Err(e) = crate::clipboard::remove_entry(remove_key) {
        log::warn!("pin_clipboard_entry: clipboard remove failed: {e}");
    }
    if crate::picker::is_open() {
        crate::events::picker_update(&app, &crate::picker::current_payload(None));
    }
    Ok(list)
}

/// 从常用词移除一条（固定在常用词区的「取消固定 / 删除」；不回填剪贴板）。
/// 返回更新后的常用词列表。
#[tauri::command]
pub fn remove_user_snippet(
    app: AppHandle,
    state: State<AppState>,
    text: String,
) -> Result<Vec<String>, String> {
    let trimmed = text.trim().to_string();
    let list = state.config.update_user_snippets(move |list| {
        list.retain(|t| t != &trimmed);
        Ok(())
    })?;
    if crate::picker::is_open() {
        crate::events::picker_update(&app, &crate::picker::current_payload(None));
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mis-tap / quick click: shorter than `EMPTY_SESSION_QUIET_MS` with
    /// nothing captured settles quietly (product decision: never an error).
    #[test]
    fn empty_session_short_without_audio_is_quiet() {
        assert!(empty_session_is_quiet(0, false));
        assert!(empty_session_is_quiet(EMPTY_SESSION_QUIET_MS - 1, false));
    }

    /// A real hold that captured nothing is a microphone failure: the original
    /// "没有录到声音" error must stay.
    #[test]
    fn empty_session_long_without_audio_reports_error() {
        assert!(!empty_session_is_quiet(EMPTY_SESSION_QUIET_MS, false));
        assert!(!empty_session_is_quiet(5_000, false));
    }

    /// Any captured audio follows the normal transcription path regardless of
    /// duration — a short utterance is still a real dictation.
    #[test]
    fn session_with_audio_is_never_quieted_by_duration() {
        assert!(!empty_session_is_quiet(0, true));
        assert!(!empty_session_is_quiet(5_000, true));
    }

    // ---- session / overlay capsule placement -------------------------------

    /// The fixed bottom-center spot (overlay default placement + session
    /// capsule per-start placement): work-area horizontal center, `margin`
    /// above the work-area bottom. Pure layer behind
    /// `position_overlay_bottom_center` / `position_session_bottom_center`.
    #[test]
    fn bottom_center_in_places_window_bottom_centered() {
        // Work area (100, 50, 1920, 1040), window 280×64, margin 48.
        let (x, y) = bottom_center_in(AREA, WINDOW, 48.0);
        assert_eq!(x, AREA.0 + (AREA.2 - WINDOW.0) / 2.0);
        assert_eq!(y, AREA.1 + AREA.3 - WINDOW.1 - 48.0);
        // Fully inside the work area (a visible placement, like clamp_window
        // guarantees after clamping).
        assert!(x >= AREA.0 && x + WINDOW.0 <= AREA.0 + AREA.2);
        assert!(y >= AREA.1 && y + WINDOW.1 <= AREA.1 + AREA.3);
    }

    /// Same math on a second-monitor work area with a non-zero origin and a
    /// DPI-scaled margin: only the margin scales; the placement stays
    /// centered on that monitor (multi-monitor + DPI safety of the session
    /// capsule's per-start positioning).
    #[test]
    fn bottom_center_in_is_origin_and_dpi_safe() {
        let area = (2000.0, 100.0, 2560.0, 1360.0);
        let (x, y) = bottom_center_in(area, WINDOW, 48.0 * 1.5);
        assert_eq!(x, 2000.0 + (2560.0 - WINDOW.0) / 2.0);
        assert_eq!(y, 100.0 + 1360.0 - WINDOW.1 - 72.0);
    }

    /// The session capsule is a window fully decoupled from the overlay: the
    /// two labels must never collide, or `get_webview_window` would hand
    /// back the wrong window and e.g. the tray overlay toggle could take the
    /// session capsule down.
    #[test]
    fn capsule_window_labels_are_distinct() {
        assert_ne!(
            crate::windowing::OVERLAY_WINDOW_LABEL,
            crate::windowing::SESSION_WINDOW_LABEL
        );
        let all = [
            crate::windowing::MAIN_WINDOW_LABEL,
            crate::windowing::OVERLAY_WINDOW_LABEL,
            crate::windowing::SESSION_WINDOW_LABEL,
            crate::windowing::HUB_WINDOW_LABEL,
            crate::windowing::RESULT_WINDOW_LABEL,
            crate::windowing::PICKER_WINDOW_LABEL,
            crate::windowing::BACKGROUND_WINDOW_LABEL,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in all.iter().skip(i + 1) {
                assert_ne!(a, b, "window labels must never collide");
            }
        }
    }

    // ---- hover-passthrough hit rect (invoke boundary) ----------------------

    use crate::mouse::HitRect;

    /// A well-formed rect survives the round through the clamp unchanged at
    /// scale 1 and is rounded **outward** at fractional scales, so the tested
    /// rect can never under-cover the DOM hit zone (edge presses must keep
    /// working — 0.5.1).
    #[test]
    fn clamped_hit_rect_converts_and_rounds_outward() {
        let rect = HitRectPayload {
            x: 88.0,
            y: 14.0,
            width: 104.0,
            height: 36.0,
        };
        assert_eq!(
            clamped_hit_rect(&rect, (280.0, 64.0), 1.0),
            Some(HitRect {
                x: 88,
                y: 14,
                w: 104,
                h: 36
            })
        );
        // 1.25 scale with fractional logical coords: origin floors, size ceils.
        let frac = HitRectPayload {
            x: 10.2,
            y: 10.2,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(
            clamped_hit_rect(&frac, (280.0, 64.0), 1.25),
            Some(HitRect {
                x: 12, // floor(12.75)
                y: 12,
                w: 13, // ceil(12.5)
                h: 13
            })
        );
    }

    /// A rect poking outside the window is intersected with it (the capsule
    /// lives inside the window); one entirely outside collapses to nothing.
    #[test]
    fn clamped_hit_rect_clamps_into_the_window() {
        let poking = HitRectPayload {
            x: 250.0,
            y: 50.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(
            clamped_hit_rect(&poking, (280.0, 64.0), 1.0),
            Some(HitRect {
                x: 250,
                y: 50,
                w: 30,
                h: 14
            })
        );
        let outside = HitRectPayload {
            x: 500.0,
            y: 500.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(clamped_hit_rect(&outside, (280.0, 64.0), 1.0), None);
    }

    /// Hostile / malformed invoke payloads can never panic or produce a
    /// usable rect: non-finite fields, zero/negative areas and degenerate
    /// scales all resolve to "nothing usable".
    #[test]
    fn clamped_hit_rect_rejects_malformed_input() {
        let nan = HitRectPayload {
            x: f64::NAN,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(clamped_hit_rect(&nan, (280.0, 64.0), 1.0), None);
        let zero_area = HitRectPayload {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 10.0,
        };
        assert_eq!(clamped_hit_rect(&zero_area, (280.0, 64.0), 1.0), None);
        let negative = HitRectPayload {
            x: 0.0,
            y: 0.0,
            width: -10.0,
            height: 10.0,
        };
        assert_eq!(clamped_hit_rect(&negative, (280.0, 64.0), 1.0), None);
        let ok = HitRectPayload {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(clamped_hit_rect(&ok, (280.0, 64.0), 0.0), None);
        assert_eq!(clamped_hit_rect(&ok, (280.0, 64.0), f64::NAN), None);
    }

    // ---- capsule-frame edge snapping -------------------------------------
    //
    // Fixed geometry for every snap test: window 280×64, work area
    // (100, 50, 1920, 1040) so the work-area origin is *not* (0, 0).

    const WINDOW: (f64, f64) = (280.0, 64.0);
    const AREA: (f64, f64, f64, f64) = (100.0, 50.0, 1920.0, 1040.0);
    const IDLE_CAPSULE: (f64, f64) = (104.0, 36.0); // standby capsule
    const SESSION_CAPSULE: (f64, f64) = (268.0, 52.0); // recording / processing capsule

    /// Capsule center line must land ON the work-area edge it docked to
    /// (≤ 2 physical px — half-hidden drawer landing, rounding slack only).
    /// The dock therefore always shows exactly half the capsule. The reported
    /// `edge` must also match the requested side: it is the renderer contract
    /// behind `set_overlay_position`'s `Some(edge)` return.
    fn assert_center_on_edge(
        window: (f64, f64),
        capsule: (f64, f64),
        snapped: SnapLanding,
        edge: &str,
    ) {
        assert_eq!(
            snapped.edge, edge,
            "{edge} dock: snap reported the wrong edge"
        );
        let offset_x = (window.0 - capsule.0) / 2.0;
        let offset_y = (window.1 - capsule.1) / 2.0;
        let center_x = snapped.pos.0 + offset_x + capsule.0 / 2.0;
        let center_y = snapped.pos.1 + offset_y + capsule.1 / 2.0;
        let distance = match edge {
            "left" => (center_x - AREA.0).abs(),
            "right" => (center_x - (AREA.0 + AREA.2)).abs(),
            "top" => (center_y - AREA.1).abs(),
            _ => (center_y - (AREA.1 + AREA.3)).abs(),
        };
        assert!(
            distance <= 2.0,
            "{edge} dock: capsule center line {distance} px from the work-area edge"
        );
    }

    /// Standby capsule (104×36) docks half-hidden on all four work-area edges:
    /// center line on the edge, capsule half outside the work area.
    #[test]
    fn idle_capsule_docks_half_hidden_on_every_edge() {
        // Drop positions are window coordinates whose *capsule* already hovers
        // near the target edge (inside the magnetic threshold).
        let left = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 20.0, 500.0).unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, left, "left");
        // Half-hidden: the capsule straddles the work-area edge.
        let capsule_left = left.pos.0 + (WINDOW.0 - IDLE_CAPSULE.0) / 2.0;
        assert!(capsule_left < AREA.0 && capsule_left + IDLE_CAPSULE.0 > AREA.0);
        let right = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 1840.0, 500.0).unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, right, "right");
        let top = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 60.0).unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, top, "top");
        let capsule_top = top.pos.1 + (WINDOW.1 - IDLE_CAPSULE.1) / 2.0;
        assert!(capsule_top < AREA.1 && capsule_top + IDLE_CAPSULE.1 > AREA.1);
        let bottom =
            snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 1010.0).unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, bottom, "bottom");
    }

    /// Session capsule (268×52) docks half-hidden on all four work-area edges.
    #[test]
    fn session_capsule_docks_half_hidden_on_every_edge() {
        let left =
            snap_overlay_position(WINDOW, Some(SESSION_CAPSULE), AREA, 108.0, 500.0).unwrap();
        assert_center_on_edge(WINDOW, SESSION_CAPSULE, left, "left");
        let right =
            snap_overlay_position(WINDOW, Some(SESSION_CAPSULE), AREA, 1760.0, 500.0).unwrap();
        assert_center_on_edge(WINDOW, SESSION_CAPSULE, right, "right");
        let top = snap_overlay_position(WINDOW, Some(SESSION_CAPSULE), AREA, 900.0, 60.0).unwrap();
        assert_center_on_edge(WINDOW, SESSION_CAPSULE, top, "top");
        let bottom =
            snap_overlay_position(WINDOW, Some(SESSION_CAPSULE), AREA, 900.0, 1030.0).unwrap();
        assert_center_on_edge(WINDOW, SESSION_CAPSULE, bottom, "bottom");
    }

    /// Snapping only anchors the winning edge; the other axis is preserved.
    /// Both capsule states share one docked window position, so the capsule
    /// never jumps when it morphs between states.
    #[test]
    fn snap_only_moves_the_winning_axis() {
        let left = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 20.0, 500.0).unwrap();
        assert!((left.pos.1 - 500.0).abs() <= 2.0);
        // Formula contract: windowX = workLeft - capsuleOffsetX - capsuleW/2
        // (= workLeft - windowW/2, independent of capsule size).
        let expected_x = AREA.0 - (WINDOW.0 - IDLE_CAPSULE.0) / 2.0 - IDLE_CAPSULE.0 / 2.0;
        assert!((left.pos.0 - expected_x).abs() <= 2.0);
        let left_session =
            snap_overlay_position(WINDOW, Some(SESSION_CAPSULE), AREA, 108.0, 500.0).unwrap();
        assert!(
            (left_session.pos.0 - left.pos.0).abs() <= 2.0,
            "both states share the dock"
        );
    }

    /// Beyond [`OVERLAY_SNAP_THRESHOLD`] from every edge: no snap at all —
    /// the caller keeps the drop (clamped). At the threshold it still snaps.
    #[test]
    fn drop_beyond_snap_threshold_does_not_snap() {
        // Capsule edge 50 px from the left edge (> 48): must not snap.
        assert_eq!(
            snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 62.0, 500.0),
            None
        );
        // Dead center: nearest edge is hundreds of px away.
        assert_eq!(
            snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 500.0),
            None
        );
        // Exactly at the threshold (48 px) still snaps.
        let snapped = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 60.0, 500.0).unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, snapped, "left");
    }

    /// No capsule parameter falls back to the historical window-frame
    /// behavior: dropped *point* picks the nearest edge, window edge lands
    /// [`OVERLAY_EDGE_GAP`] from it, unconditionally.
    #[test]
    fn without_capsule_falls_back_to_window_frame_behavior() {
        // Left: drop point 70 px from the work-area left → window at +10 px.
        assert_eq!(
            snap_overlay_position(WINDOW, None, AREA, 30.0, 500.0),
            Some(SnapLanding {
                pos: (AREA.0 + OVERLAY_EDGE_GAP, 500.0),
                edge: "left",
            })
        );
        // Right: drop point 20 px from the work-area right edge.
        assert_eq!(
            snap_overlay_position(WINDOW, None, AREA, 2000.0, 500.0),
            Some(SnapLanding {
                pos: (AREA.0 + AREA.2 - WINDOW.0 - OVERLAY_EDGE_GAP, 500.0),
                edge: "right",
            })
        );
        // Unconditional: far from every edge it still snaps to the nearest
        // one (no magnetic threshold in the legacy path).
        assert!(snap_overlay_position(WINDOW, None, AREA, 900.0, 500.0).is_some());
    }

    /// A degenerate or larger-than-window capsule is malformed input: it
    /// cannot define a visible frame, so the legacy snap takes over.
    #[test]
    fn malformed_capsule_sizes_fall_back_to_window_frame() {
        let legacy = snap_overlay_position(WINDOW, None, AREA, 30.0, 500.0);
        for bad in [
            (0.0, 36.0),
            (-104.0, 36.0),
            (104.0, 0.0),
            (300.0, 36.0),  // wider than the window
            (104.0, 128.0), // taller than the window
            (f64::NAN, 36.0),
            (104.0, f64::INFINITY),
        ] {
            assert_eq!(
                snap_overlay_position(WINDOW, Some(bad), AREA, 30.0, 500.0),
                legacy,
                "capsule {bad:?} must fall back to the window-frame snap"
            );
        }
    }

    /// Re-clamping a half-hidden dock (show / re-anchor path) must be a no-op:
    /// the capsule center line on the work-area edge is a legal position, so
    /// re-clamping may never pull it back.
    #[test]
    fn snapped_position_survives_reclamp() {
        let frame = OverlayFrame {
            area_x: AREA.0,
            area_y: AREA.1,
            area_w: AREA.2,
            area_h: AREA.3,
            window_w: WINDOW.0,
            window_h: WINDOW.1,
            monitor_scale: 1.0,
            window_scale: 1.0,
        };
        // Derive each drop from the desired dock instead of hand-picking
        // points shared by both capsules: the target-edge capsule side sits
        // DROP_INSET px *inside* the work-area edge, so the drop is always
        // within OVERLAY_SNAP_THRESHOLD (48) for every capsule size. A single
        // shared drop can snap for one capsule yet exceed the threshold for
        // the other (e.g. the left drop (20, 500) puts the session capsule's
        // left side 74 px from the work-area left — beyond 48 — so it legally
        // returns None while the standby capsule snaps).
        const DROP_INSET: f64 = 8.0;
        for edge in ["left", "right", "top", "bottom"] {
            for capsule in [IDLE_CAPSULE, SESSION_CAPSULE] {
                let offset_x = (WINDOW.0 - capsule.0) / 2.0;
                let offset_y = (WINDOW.1 - capsule.1) / 2.0;
                // Capsule side = target work-area edge ± DROP_INSET.
                let drop = match edge {
                    "left" => (AREA.0 + DROP_INSET - offset_x, 500.0),
                    "right" => (AREA.0 + AREA.2 - DROP_INSET - offset_x - capsule.0, 500.0),
                    "top" => (900.0, AREA.1 + DROP_INSET - offset_y),
                    _ => (900.0, AREA.1 + AREA.3 - DROP_INSET - offset_y - capsule.1),
                };
                let snapped =
                    snap_overlay_position(WINDOW, Some(capsule), AREA, drop.0, drop.1).unwrap();
                assert_eq!(
                    frame.clamp_center(snapped.pos.0, snapped.pos.1),
                    snapped.pos,
                    "{edge} dock ({capsule:?}) must survive the show-path re-clamp"
                );
            }
        }
    }

    /// Center-based clamp: any position whose *center* is inside the work area
    /// (including half-hidden hugging positions) is left alone; only a center
    /// outside the work area is pulled to the nearest edge — and never further,
    /// so the capsule is never fully hidden.
    #[test]
    fn clamp_center_keeps_near_edge_and_pulls_wayward_centers() {
        let frame = OverlayFrame {
            area_x: AREA.0,
            area_y: AREA.1,
            area_w: AREA.2,
            area_h: AREA.3,
            window_w: WINDOW.0,
            window_h: WINDOW.1,
            monitor_scale: 1.0,
            window_scale: 1.0,
        };
        // Half-hidden dock (center on the edge): unchanged.
        let docked_x = AREA.0 - WINDOW.0 / 2.0;
        assert_eq!(frame.clamp_center(docked_x, 500.0), (docked_x, 500.0));
        // Center slightly inside (window half outside the work area): unchanged.
        assert_eq!(
            frame.clamp_center(docked_x + 10.0, 500.0),
            (docked_x + 10.0, 500.0)
        );
        // Center outside the work area: pulled exactly onto the edge.
        assert_eq!(
            frame.clamp_center(docked_x - 30.0, 500.0),
            (docked_x, 500.0)
        );
        // Same on the vertical axis.
        let docked_y = AREA.1 + AREA.3 - WINDOW.1 / 2.0;
        assert_eq!(
            frame.clamp_center(900.0, docked_y + 30.0),
            (900.0, docked_y)
        );
        assert_eq!(
            frame.clamp_center(900.0, docked_y - 10.0),
            (900.0, docked_y - 10.0)
        );
    }

    /// The optional `capsule` argument is parsed defensively: malformed JSON
    /// shapes are ignored (→ legacy snap) and never error or panic.
    #[test]
    fn capsule_dims_ignores_malformed_arguments() {
        assert_eq!(
            capsule_dims(&Some(serde_json::json!({ "width": 104, "height": 36 }))),
            Some((104.0, 36.0))
        );
        assert_eq!(capsule_dims(&None), None);
        assert_eq!(capsule_dims(&Some(serde_json::json!(null))), None);
        assert_eq!(capsule_dims(&Some(serde_json::json!("wide"))), None);
        assert_eq!(
            capsule_dims(&Some(serde_json::json!({ "width": 104 }))),
            None
        );
        assert_eq!(
            capsule_dims(&Some(serde_json::json!({ "width": "104", "height": 36 }))),
            None
        );
    }

    /// `set_overlay_position`'s renderer-facing return contract
    /// (`Result<Option<String>, String>` → JSON `string | null`), resolved on
    /// the pure snap layer: a snapped drop yields the docked edge, a drop
    /// beyond the magnetic threshold yields `None` (renderer keeps the
    /// expanded capsule). The reset branch is the third variant — it never
    /// snaps, so it always returns `None` (see [`overlay_reset_patch`]).
    #[test]
    fn snap_reports_docked_edge_for_renderer_contract() {
        let left = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 20.0, 500.0).unwrap();
        assert_eq!(left.edge, "left");
        let right = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 1840.0, 500.0).unwrap();
        assert_eq!(right.edge, "right");
        let top = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 60.0).unwrap();
        assert_eq!(top.edge, "top");
        let bottom =
            snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 1010.0).unwrap();
        assert_eq!(bottom.edge, "bottom");
        // Beyond the threshold → no snap → renderer receives `null` (expanded).
        assert_eq!(
            snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 900.0, 500.0),
            None
        );
        // The compact 36×36 capsule must re-dock from an already-docked spot:
        // a persist run while docked keeps reporting the edge (no flapping).
        const COMPACT: (f64, f64) = (36.0, 36.0);
        let docked_x = AREA.0 - (WINDOW.0 - COMPACT.0) / 2.0 - COMPACT.0 / 2.0;
        let again = snap_overlay_position(WINDOW, Some(COMPACT), AREA, docked_x, 500.0).unwrap();
        assert_eq!(again.edge, "left");
    }

    /// Dock state persists next to the position: a snapped drop stores the
    /// edge, a clamped-only drop stores `null`, and the reset path clears
    /// both. `position_overlay_persisted` (position) + `getConfig`
    /// (`overlayDocked`) replay exactly these two fields across a restart.
    #[test]
    fn config_patches_persist_dock_state_with_position() {
        let docked = overlay_position_patch((100.0, 500.0), Some("left"));
        assert_eq!(
            docked["app"]["overlayPosition"]["x"].as_f64(),
            Some(100.0),
            "position must be stored alongside the dock"
        );
        assert_eq!(docked["app"]["overlayDocked"].as_str(), Some("left"));

        let clamped_only = overlay_position_patch((900.0, 500.0), None);
        assert!(clamped_only["app"]["overlayPosition"]["x"].is_number());
        assert!(
            clamped_only["app"]["overlayDocked"].is_null(),
            "a clamped-only drop must clear the dock"
        );

        let reset = overlay_reset_patch();
        assert!(reset["app"]["overlayPosition"].is_null());
        assert!(reset["app"]["overlayDocked"].is_null());
    }

    /// 0.5.7 regression (user report "拖过头反而不吸"): a dropped capsule whose
    /// side has **crossed** a work-area edge must dock on that edge instead of
    /// being rejected. The old `abs()` distance folded an overflow back into
    /// the `0..=48` window from the other side, so any overflow deeper than 48
    /// px (e.g. the capsule half past the edge = 52 px) read as "far away" and
    /// returned `None`. Signed distances fix it: every negative distance
    /// qualifies, however deep — overflow is a stronger edge signal than a
    /// touch. Covered here for all four edges at two depths (10 px past = the
    /// user's "拖过头 20px" scenario band; 100 px past = far beyond the 48
    /// threshold) and both capsule states, and each landing must survive the
    /// show-path re-clamp (the decision runs on the raw dropped coordinates).
    #[test]
    fn overflowing_drop_still_docks_on_every_edge() {
        let frame = OverlayFrame {
            area_x: AREA.0,
            area_y: AREA.1,
            area_w: AREA.2,
            area_h: AREA.3,
            window_w: WINDOW.0,
            window_h: WINDOW.1,
            monitor_scale: 1.0,
            window_scale: 1.0,
        };
        for overhang in [10.0, 100.0] {
            for edge in ["left", "right", "top", "bottom"] {
                for cap in [IDLE_CAPSULE, SESSION_CAPSULE] {
                    let ox = (WINDOW.0 - cap.0) / 2.0;
                    let oy = (WINDOW.1 - cap.1) / 2.0;
                    // The capsule's target side sits `overhang` px *outside*
                    // the work-area edge (window coords, capsule centered).
                    let drop = match edge {
                        "left" => (AREA.0 - overhang - ox, 500.0),
                        "right" => (AREA.0 + AREA.2 + overhang - ox - cap.0, 500.0),
                        "top" => (900.0, AREA.1 - overhang - oy),
                        _ => (900.0, AREA.1 + AREA.3 + overhang - oy - cap.1),
                    };
                    let snap = snap_overlay_position(WINDOW, Some(cap), AREA, drop.0, drop.1);
                    assert!(snap.is_some(), "{edge} overhang {overhang} must dock");
                    let snapped = snap.unwrap();
                    assert_center_on_edge(WINDOW, cap, snapped, edge);
                    assert_eq!(
                        frame.clamp_center(snapped.pos.0, snapped.pos.1),
                        snapped.pos,
                        "{edge} overflow landing must survive the show-path re-clamp"
                    );
                }
            }
        }
    }

    /// Multi-edge drops pick the strongest edge signal: the smallest signed
    /// distance — a deep overflow beats a merely close touch on another axis —
    /// and an exact tie keeps the historical left > right > top > bottom
    /// priority (the if-chain order in `snap_overlay_position`). With the old
    /// `abs()` distances the first case wrongly docked **top** (|−100| > 20
    /// lost the min) instead of the overflowed right edge.
    #[test]
    fn deepest_edge_signal_wins_and_ties_keep_historical_priority() {
        // Overhanging the right edge by 100 px while only 20 px inside the top
        // edge: the overflow is the stronger signal → docks right.
        let hit = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 1928.0, 56.0);
        let snapped = hit.unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, snapped, "right");
        // Exact tie (30 px inside the left and top edges): left wins.
        let hit = snap_overlay_position(WINDOW, Some(IDLE_CAPSULE), AREA, 42.0, 66.0);
        let tied = hit.unwrap();
        assert_center_on_edge(WINDOW, IDLE_CAPSULE, tied, "left");
    }

    /// The compact docked capsule must re-dock from its own docked spot on
    /// every edge (0.5.6 A-补 contract, `snap_reports_docked_edge_for_renderer_contract`
    /// extended to all four edges): a persist run while docked keeps reporting
    /// the edge instead of flapping to the expanded capsule. The docked spot
    /// is itself an overflow state (center line on the edge → capsule half
    /// out), so this also locks the signed-distance fix against a revert.
    #[test]
    fn compact_docked_capsule_redocks_on_every_edge() {
        const COMPACT: (f64, f64) = (36.0, 36.0);
        let offset_x = (WINDOW.0 - COMPACT.0) / 2.0;
        let offset_y = (WINDOW.1 - COMPACT.1) / 2.0;
        for edge in ["left", "right", "top", "bottom"] {
            // Feed the exact half-hidden landing for this edge back as a drop.
            let docked = match edge {
                "left" => (AREA.0 - offset_x - COMPACT.0 / 2.0, 500.0),
                "right" => (AREA.0 + AREA.2 - offset_x - COMPACT.0 / 2.0, 500.0),
                "top" => (900.0, AREA.1 - offset_y - COMPACT.1 / 2.0),
                _ => (900.0, AREA.1 + AREA.3 - offset_y - COMPACT.1 / 2.0),
            };
            let snap = snap_overlay_position(WINDOW, Some(COMPACT), AREA, docked.0, docked.1);
            assert!(snap.is_some(), "docked {edge} capsule must re-dock");
            let again = snap.unwrap();
            assert_center_on_edge(WINDOW, COMPACT, again, edge);
        }
    }

    // ---- log message sanitization -------------------------------------------

    /// Line breaks are escaped (single-line log records) and other control
    /// characters (ANSI escape fragments etc.) are dropped.
    #[test]
    fn sanitize_log_message_escapes_breaks_and_drops_controls() {
        let out = sanitize_log_message("a\nb\r\u{1b}[31mc\td");
        assert_eq!(out, "a\\nb\\r[31mc\td");
    }

    /// `sk-…` tokens are masked at token boundaries; ordinary words containing
    /// the same letters are left alone.
    #[test]
    fn sanitize_log_message_redacts_api_key_tokens() {
        assert_eq!(
            sanitize_log_message("key sk-c2e53kizwio8btm failed"),
            "key sk-*** failed"
        );
        assert_eq!(sanitize_log_message("task-name stays"), "task-name stays");
        // 其他厂商 key 形态同样掩码
        assert_eq!(
            sanitize_log_message("pat ghp_ABC123 and AIzaXYZ789"),
            "pat ghp_*** and AIza***"
        );
    }

    /// The length cap keeps a hostile renderer from bloating the log file.
    #[test]
    fn sanitize_log_message_caps_length() {
        let out = sanitize_log_message(&"x".repeat(5000));
        assert_eq!(out.chars().count(), 4096);
    }
}
