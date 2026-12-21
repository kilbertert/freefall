//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use serde_json::{Value, json};

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, CommandImage, DisplayInfo, Mode, Point};

/// `open` on a client without a launcher (the default [`Input::open`]).
pub const NO_OPEN: &str = "bad_command: this client cannot open apps or folders yet";
/// `copy` on a client without a clipboard writer (the default [`Input::copy`]).
pub const NO_COPY: &str = "bad_command: this client cannot copy pictures yet";

/// A capture cycle whose pixels must not leave the machine (the Windows
/// `SecureFieldMask` focused-field check): no frame is sent and
/// `client.state` reports `frames_held` until frames flow again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHold {
    /// `client.state.frames_held`: passwordField, secureInput, axDenied,
    /// axTimeout, webAreaDeep or unknownFocus.
    pub reason: String,
    /// What the overlay says meanwhile, e.g. "Paused: password field focused".
    pub message: String,
}

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
    /// Checked by the session right before every `grab`: `Some` holds this
    /// frame (nothing is grabbed or sent). Default: frames always flow.
    fn hold(&mut self, _display: u32, _plan: &CapturePlan) -> Option<FrameHold> {
        None
    }
    /// Password fields last seen on screen, `[x, y, w, h]` in global points
    /// (blacked out of frames; drawings must not cover them).
    fn password_rects(&self) -> Vec<[f64; 4]> {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

pub trait Accessibility {
    /// Resolve a named or foreground app for a Full Screen query only.
    fn query_unbound(
        &mut self,
        _app: Option<&str>,
        _region: [f64; 4],
        _frame: [u32; 2],
    ) -> Result<(Option<String>, Vec<AxElement>), String> {
        Ok((None, Vec::new()))
    }

    /// Focused [role, title] and app name. Never report a password or
    /// focus outside the supplied target instance.
    fn focused_summary(&self, _target: Option<TargetBinding>) -> Option<([String; 2], Option<String>)> {
        None
    }

    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// True when this backend resolves the target window dynamically at event
    /// time in full-screen `Mode::Background` (like macOS `Freefall.app`),
    /// instead of requiring a pre-bound `--private` target.
    fn supports_unbound_background(&self) -> bool {
        false
    }
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
    /// Called once at the start of every brain command, before anything
    /// else runs for it, so one-shot state (a verified Background select-all)
    /// never outlives the command right after the one that made it.
    fn begin_command(&mut self) {}
    /// `open "target"`, after the mode gate. `private` is the bound app's
    /// name in Private mode. Returns the `observed` value. The default opens
    /// nothing: it plans in dry-run and refuses to act.
    fn open(&mut self, target: &str, mode: Mode, private: Option<&str>) -> Result<Value, String> {
        default_open(target, mode, private)
    }
    /// `copy X Y W H`: put the brain's PNG on the clipboard (or validate and
    /// plan it in dry-run). Returns the `observed` value (`via: clipboard` or
    /// `via: dry-run`).
    fn copy(&mut self, _image: &CommandImage, mode: Mode) -> Result<Value, String> {
        if mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["copy"] }));
        }
        Err(NO_COPY.into())
    }
    /// The pointer in global points, for a `client.state` the session sends
    /// on its own (a frame hold starting or ending). None: not known.
    fn pointer(&self) -> Option<Point> {
        None
    }
}

/// `open` without a launcher: a Private session opens only its own app
/// (`Notepad` is `notepad.exe`); dry-run plans it; acting says the client
/// cannot, instead of acknowledging it.
pub fn default_open(target: &str, mode: Mode, private: Option<&str>) -> Result<Value, String> {
    let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
    if let Some(bound) = private
        && app(target) != app(bound)
    {
        return Err("off_target_app".into());
    }
    if mode == Mode::DryRun {
        return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
    }
    Err(NO_OPEN.into())
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}
