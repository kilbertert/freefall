//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, FrameHold, Input};
use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::media;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    session_with_ax(mode, private, None)
}

fn session_with_ax(
    mode: Mode,
    private: bool,
    ax: Option<Box<dyn Accessibility>>,
) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, handles) = fakes::backends(private.then_some(APP));
    if let Some(ax) = ax {
        backends.ax = ax;
    }
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn frames_say_they_were_captured_after_the_inputs_before_them() {
    // The brain's settle counts a frame captured after a command's `at` as
    // showing that command, even when the frame beats the acknowledgement.
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let first = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"}]),
    );
    let at = r[0]["at"].as_f64().unwrap();
    assert!(first <= at);
    std::thread::sleep(Duration::from_millis(2));
    assert!(c.capture_once().unwrap());
    let ts = brain.expect("media")["ts"].as_f64().unwrap();
    let captured = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    assert!(at < captured && captured <= ts, "{at} < {captured} <= {ts}");
}

#[test]
fn commands_inherit_the_batch_frame_unless_they_name_their_own() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], 1);
    brain.expect(ev::FRAME_META);
    let mut send = |batch| {
        brain.say(ev::COMMANDS, batch);
        c.pump(T).unwrap();
        brain.expect(ev::COMMAND_RESULTS)["results"].take()
    };

    let results = send(json!({"frame_seq": 1, "cmds": [
        {"cmd_id": "batch", "line": "click 10 20"},
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 99},
        {"cmd_id": "own", "line": "click 10 20", "frame_seq": 0, "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true, "{results}");
    assert_eq!(results[0]["observed"]["planned"][0], "mouse_move 10.5 20.5");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[2]["error"], "no_frame_mapping");

    let results = send(json!({"frame_seq": 99, "cmds": [
        {"cmd_id": "override", "line": "click 10 20", "frame_seq": 1},
        {"cmd_id": "unavailable", "line": "click 10 20", "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");

    let results = send(json!({"cmds": [
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 1},
        {"cmd_id": "missing", "line": "click 10 20"}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_before_the_first_frame_read_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

struct ReportingAx {
    private: bool,
}

impl Accessibility for ReportingAx {
    fn tree(&mut self, target: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
        assert!(self.private);
        assert_eq!(target, APP);
        Ok(vec![button("Private", [10, 10, 100, 30], true)])
    }

    fn act(&mut self, _: TargetBinding, _: &AxElement, _: &AxAction) -> Result<&'static str, String> {
        unreachable!()
    }

    fn query_unbound(
        &mut self,
        app: Option<&str>,
        region: [f64; 4],
        frame: [u32; 2],
    ) -> Result<(Option<String>, Vec<AxElement>), String> {
        assert!(!self.private);
        assert_eq!(region, [0.0, 0.0, 1280.0, 800.0]);
        assert_eq!(frame, fakes::FIXTURE_SIZE);
        let element = AxElement {
            role: "field".into(),
            title: Some("Search".into()),
            ..Default::default()
        };
        Ok((Some(app.unwrap_or("Foreground").into()), vec![element]))
    }

    fn focused_summary(&self, target: Option<TargetBinding>) -> Option<([String; 2], Option<String>)> {
        assert_eq!(target, self.private.then_some(APP));
        let name = if self.private { "fixtureapp" } else { "Foreground" };
        Some((["field".into(), "Search".into()], Some(name.into())))
    }
}

#[test]
fn full_screen_queries_use_the_latest_frame_and_named_or_foreground_app() {
    let (mut c, mut brain, _) = session_with_ax(Mode::Guide, false, Some(Box::new(ReportingAx { private: false })));
    assert!(c.mapping_for_seq(None).is_none());
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect(ev::FRAME_META);
    assert_eq!(c.mapping_for_seq(Some(99)), c.mapping_for_seq(Some(1)));
    for app in [Some("Editor"), None] {
        brain.say(ev::AX_QUERY, json!({"query_id":"q1", "app":app}));
        c.pump(T).unwrap();
        let result = brain.expect(ev::AX_RESULT);
        assert_eq!(result["app"], app.unwrap_or("Foreground"));
        assert_eq!(result["frame"], json!(fakes::FIXTURE_SIZE));
        assert_eq!(result["elements"][0]["title"], "Search");
    }
}

#[test]
fn private_queries_and_focus_stay_bound_even_when_another_app_is_requested() {
    let (mut c, mut brain, h) = session_with_ax(Mode::Guide, true, Some(Box::new(ReportingAx { private: true })));
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect(ev::FRAME_META);
    brain.expect(ev::AX_ELEMENTS);
    brain.say(ev::AX_QUERY, json!({"query_id":"q1", "app":"Other"}));
    c.pump(T).unwrap();
    let result = brain.expect(ev::AX_RESULT);
    assert_eq!(result["app"], "FixtureApp");
    assert_eq!(result["elements"][0]["title"], "Private");
    *h.pointer.borrow_mut() = Some(Point { x: 10.0, y: 20.0 });
    assert!(c.publish_live_state().unwrap());
    assert_eq!(brain.expect(ev::CLIENT_STATE)["frontmost_app"], "FixtureApp");
}

#[test]
fn live_state_deduplicates_coarsely_but_sends_precise_pointer_and_fresh_focus() {
    let (mut c, mut brain, h) = session_with_ax(Mode::Drive, false, Some(Box::new(ReportingAx { private: false })));
    c.cfg.drive_consent = true;
    *h.pointer.borrow_mut() = Some(Point { x: 24.0, y: -21.0 });
    assert!(c.publish_live_state().unwrap());
    let state = brain.expect(ev::CLIENT_STATE);
    assert_eq!(state["pointer"], json!({"x":24.0,"y":-21.0}));
    assert_eq!(state["drive_consent"], true);
    assert_eq!(state["frontmost_app"], "Foreground");
    assert_eq!(state["ax_focus"], json!({"role":"field","title":"Search"}));
    *h.pointer.borrow_mut() = Some(Point { x: 22.0, y: -24.0 });
    assert!(!c.publish_live_state().unwrap());
    assert!(brain.idle());
    *h.pointer.borrow_mut() = Some(Point { x: 22.0, y: -25.0 });
    assert!(c.publish_live_state().unwrap());
    assert_eq!(brain.expect(ev::CLIENT_STATE)["pointer"]["y"], -25.0);
    h.held
        .borrow_mut()
        .apply(&PlannedEvent::KeyDown { key: "shift".into() });
    assert!(c.publish_live_state().unwrap());
    assert_eq!(brain.expect(ev::CLIENT_STATE)["held"], json!(["shift"]));
    command(&mut brain, &mut c, json!([{"cmd_id":"c_1","line":"wait 0"}]));
    assert!(c.publish_live_state().unwrap());
    assert_eq!(brain.expect(ev::CLIENT_STATE)["ax_focus"]["after_cmd"], "c_1");
    *h.hold.borrow_mut() = Some(FrameHold {
        reason: "axTimeout".into(),
        message: "Paused".into(),
    });
    assert!(!c.capture_once().unwrap());
    let hold = brain.expect(ev::CLIENT_STATE);
    assert!(c.publish_live_state().unwrap());
    let live = brain.expect(ev::CLIENT_STATE);
    assert_eq!(live["frames_held"], "axTimeout");
    assert_eq!(live["frames_held_since"], hold["frames_held_since"]);
    assert!(!c.publish_live_state().unwrap());
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn background_refuses_focus_stealing_element_lines_and_says_why() {
    // #747: in Background mode a focus line, or a press on a text field (which
    // focuses it), would pull the target to the front. The client refuses it
    // before the backend is called, and the refusal goes back to the brain as
    // a failed result with a reason, never dropped.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let field = AxNode {
        role: "field".into(),
        title: Some("Name".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree
        .borrow_mut()
        .extend([button("Search", [600, 300, 80, 30], true), field]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["role"], json!("field"));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "focus #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c3", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c5", "line": "type #2 \"Ada\"", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    assert_eq!(r.len(), 5, "every line gets a result: {r:?}");
    for (i, id) in ["c1", "c2", "c3"].iter().enumerate() {
        assert_eq!(r[i]["cmd_id"], json!(id));
        assert_eq!(r[i]["ok"], json!(false), "{id} is refused: {}", r[i]);
        let why = r[i]["error"].as_str().expect("a refusal carries its reason");
        assert!(why.starts_with("background_focus: "), "{why}");
        assert!(why.contains("Drive mode"), "the reason says what to do instead: {why}");
    }
    // Pressing a button and typing into a field still run in Background.
    assert_eq!(r[3]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[4]["observed"]["via"], json!("ax-insert"));
    let acted = h.acted.borrow();
    assert_eq!(acted.len(), 2, "the refused lines never reached the backend: {acted:?}");
    assert!(acted.iter().all(|(_, a)| *a != AxAction::Focus));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn windows_private_session_announces_the_selected_display_before_the_first_frame() {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};

    struct Screens(fakes::FakeCapture);

    impl Capture for Screens {
        fn displays(&self) -> Vec<DisplayInfo> {
            let screen = |id, origin| DisplayInfo {
                id,
                origin,
                ..self.0.display.clone()
            };
            vec![
                screen(1, [0.0, 0.0]),
                screen(3, [1280.0, 0.0]),
                screen(7, [-1280.0, -200.0]),
            ]
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            let d = self.displays().into_iter().find(|d| d.id == display)?;
            Some([d.origin[0], d.origin[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [-1280.0, -200.0, 1280.0, 800.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.0.grab(display, plan)
        }
    }

    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Screens(fakes::FakeCapture {
        owner: Some(APP),
        ..Default::default()
    }));
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 7,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create: SessionCreate = serde_json::from_value(brain.expect("session.create")).unwrap();
    assert_eq!(create.displays.iter().map(|d| d.id).collect::<Vec<_>>(), [7, 1, 3]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["display"], 7);
    assert_eq!(meta["region"], json!([-1280.0, -200.0, 1280.0, 800.0]));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "p", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["planned"][0], "mouse_move -1269.5 -189.5");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn each_capture_cycle_reads_the_live_display_layout() {
    // Public #748: a monitor moved after startup. The session refreshes the
    // layout before it reads bounds, so the frame's region follows the
    // monitor instead of the startup coordinates (Private mode found no
    // target window there before).
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Moving {
        inner: fakes::FakeCapture,
        /// Where the OS has the monitor now; `live` catches up on refresh.
        os: Rc<Cell<[f64; 2]>>,
        live: [f64; 2],
    }

    impl Capture for Moving {
        fn refresh(&mut self) {
            self.live = self.os.get();
        }
        fn displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                origin: self.live,
                ..self.inner.display.clone()
            }]
        }
        fn display_bounds(&self, _display: u32) -> Option<[f64; 4]> {
            let d = &self.inner.display;
            Some([self.live[0], self.live[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            // Windows are always read live, as on Windows.
            let o = self.os.get();
            vec![WindowInfo {
                owner: APP,
                rect: [o[0] + 10.0, o[1] + 10.0, 400.0, 300.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let os = Rc::new(Cell::new([0.0, 0.0]));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Moving {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        os: os.clone(),
        live: [0.0, 0.0],
    });
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([2.0, 2.0, 416.0, 316.0])
    );
    brain.expect("ax.elements");

    // The user moves the monitor 1280 points right and 200 down. The
    // window keeps its place on it; the region (8 points of padding)
    // follows.
    os.set([1280.0, 200.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([1282.0, 202.0, 416.0, 316.0])
    );
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("freefall-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("freefall-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![esc(1.0), esc(1.2)]]));
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: this client cannot open apps or folders yet")
    );
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn open_reaches_the_input_backend_with_the_private_app() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "mode": mode}]);
    // Full screen: the backend gets the target and no Private app.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    command(&mut brain, &mut c, open("https://example.com", "background"));
    assert_eq!(
        h.opened.borrow().last().unwrap(),
        &(
            "https://example.com".to_string(),
            Mode::Background,
            Some("FixtureApp".to_string())
        ),
        "the backend decides Private rules (a bound browser may open a link)"
    );
    // Dry-run goes to the backend too (it resolves without launching).
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        h.opened.borrow().as_slice(),
        &[("Notepad".to_string(), Mode::DryRun, None)]
    );
}

#[test]
fn open_and_copy_are_refused_in_guide_before_any_backend() {
    let (mut c, mut brain, h) = session(Mode::Guide, false);
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "open \"Notepad\""},
            {"cmd_id": "c2", "line": "copy 0 0 20 20", "image": {"png": "iVBORw0KGgo="}},
        ]),
    );
    for res in &r {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert!(res["error"].as_str().unwrap().starts_with("guide_mode"), "{res}");
    }
    assert!(h.opened.borrow().is_empty());
    assert!(h.copied.borrow().is_empty());
}

#[test]
fn copy_needs_its_picture_plans_in_dry_run_and_writes_in_acting_modes() {
    let png = json!({"png": "iVBORw0KGgo=", "width": 20, "height": 20});
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "copy 0 0 20 20", "image": png},
            {"cmd_id": "c2", "line": "copy 0 0 20 20"},
        ]),
    );
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["copy"]}));
    assert_eq!(r[1]["error"], json!("bad_command: copy came without a picture"));
    assert!(h.copied.borrow().is_empty(), "dry-run writes no clipboard");

    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "copy 0 0 20 20", "image": png}]),
    );
    assert_eq!(r[0]["observed"], json!({"via": "clipboard"}));
    assert_eq!(
        h.copied.borrow().as_slice(),
        &[("iVBORw0KGgo=".to_string(), Mode::Background)]
    );
    assert!(h.posted.borrow().is_empty(), "copy posts no input events");
}

#[test]
fn every_command_begins_on_the_input_backend() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "say \"a\""), cmd("c2", "bogus line"), cmd("c3", "click 1 1")]),
    );
    assert_eq!(*h.commands.borrow(), 3, "noop, rejected and acting lines all begin");
}

#[test]
fn a_held_frame_sends_nothing_and_client_state_says_why() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    *h.pointer.borrow_mut() = Some(Point { x: 5.0, y: 6.0 });
    *h.hold.borrow_mut() = Some(FrameHold {
        reason: "passwordField".into(),
        message: "Paused: password field focused".into(),
    });
    assert!(!c.capture_once().unwrap(), "held: no frame");
    assert_eq!(*h.grabs.borrow(), 0, "not even grabbed");
    let state = brain.expect("client.state");
    assert_eq!(state["frames_held"], json!("passwordField"));
    assert_eq!(state["pointer"], json!({"x": 5.0, "y": 6.0}));
    let since = state["frames_held_since"].as_f64().unwrap();
    assert_eq!(c.frames_held(), Some(("passwordField", since)));
    // Still held: no repeat state, and the periodic state carries the hold.
    assert!(!c.capture_once().unwrap());
    assert!(brain.idle(), "unchanged hold sends nothing new");
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, None).unwrap();
    let state = brain.expect("client.state");
    assert_eq!(state["frames_held"], json!("passwordField"));
    assert_eq!(state["frames_held_since"], json!(since));
    // Frames flow again: one state without the hold, then the frame.
    *h.hold.borrow_mut() = None;
    assert!(c.capture_once().unwrap());
    let state = brain.expect("client.state");
    assert_eq!(state.get("frames_held"), None, "{state}");
    assert_eq!(brain.expect("media")["seq"], json!(1));
    assert_eq!(c.frames_held(), None);
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_wait_holds_back_later_commands_and_the_session_stays_responsive() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let ids = |v: Value| -> Vec<Value> {
        let results = v["results"].as_array().unwrap();
        results.iter().map(|r| r["cmd_id"].clone()).collect()
    };
    let start = Instant::now();
    let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line});
    brain.say(
        "computer.commands",
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 150"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(ids(brain.expect("computer.command.results")), ["c1"]);
    // Frames, queries and more commands are handled while it waits.
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    brain.expect("ax.result");
    brain.say("computer.commands", json!({"cmds": [line("c4", "say \"c\"")]}));
    c.pump(T).unwrap();
    assert!(brain.idle(), "c4 keeps its place in the queue");
    while c.results.len() < 4 {
        c.pump(Duration::from_secs(5)).unwrap(); // returns when the wait is over, not after 5 s
    }
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(150) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(ids(brain.expect("computer.command.results")), ["c2", "c3", "c4"]);
}

#[test]
fn stop_cuts_a_wait_short_and_drops_what_follows() {
    let batch = json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "wait 60"), cmd("c3", "press a")]});
    let (mut c, mut brain, h) = drive_session();
    brain.say("computer.commands", batch.clone());
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    assert_eq!(c.on_user_event(CLICK).unwrap(), Decision::Interrupt);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let refused = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(refused[1]["error"], json!("bad_command: interrupted by the user"));

    // The brain ends the task: nothing is sent back, and Shift comes up.
    brain.say("computer.commands", batch);
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    std::thread::sleep(Duration::from_millis(80)); // the wait is over too, but the task ended first
    c.pump(T).unwrap();
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle());
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    let once = ["key_down shift", "key_up shift"];
    assert_eq!(posted, [once, once].concat(), "never `press a`");
}

/// Accept a move between refusals. Leave input classification to the session.
struct OffTargetInput {
    inner: Box<dyn Input>,
    error: &'static str,
}

impl Input for OffTargetInput {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if matches!(events, [PlannedEvent::MouseMove { .. }]) {
            self.inner.post(events, mode, target)
        } else {
            Err(self.error.into())
        }
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
}

fn off_target_session(client: &str, mode: Mode, error: &'static str) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.input = Box::new(OffTargetInput {
        inner: backends.input,
        error,
    });
    let mut cfg = ClientConfig::new(client);
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, h)
}

#[test]
fn background_off_target_window_refusals_get_distinct_local_hints() {
    let (mut c, mut brain, h) = off_target_session("freefall-windows/0.1", Mode::Background, "off_target_window");
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg("p1", "click 10 20"),
            bg("ok", "move 30 40"),
            bg("k1", r#"type "search words""#),
            bg("k2", "press return"),
            bg("p2", "scroll 20 30 0 1"),
        ]),
    );
    assert_eq!(r.len(), 5);
    for (res, id) in r.iter().zip(["p1", "ok", "k1", "k2", "p2"]) {
        assert_eq!(res["cmd_id"], id);
        assert_eq!(res["ok"], id == "ok");
        if id == "ok" {
            assert_eq!(res["observed"]["via"], "pid-events");
        } else {
            assert_eq!(res["error"], "off_target_window");
            assert!(res.get("observed").is_none());
        }
    }
    let pointer = "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
    let keyboard = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";
    assert_eq!(
        c.refusal_hints().collect::<Vec<_>>(),
        [
            format!("p1: {pointer}"),
            format!("k1: {keyboard}"),
            format!("k2: {keyboard}"),
            format!("p2: {pointer}")
        ]
    );
    assert!(c.log.is_empty() && c.said.is_empty());
    assert_eq!(h.posted.borrow().len(), 1);
    assert_eq!(h.released.borrow().len(), 4);
}

#[test]
fn off_target_window_hints_stay_gated_to_exact_windows_background_post_failures() {
    let windows = "freefall-windows/0.1";
    for (client, mode, error) in [
        ("freefall-linux/0.1", Mode::Background, "off_target_window"),
        (windows, Mode::Drive, "off_target_window"),
        (
            windows,
            Mode::Background,
            "off_target_window: the target app is not in front",
        ),
        (windows, Mode::Background, "input: blocked part way (fake)"),
    ] {
        let (mut c, mut brain, _) = off_target_session(client, mode, error);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1}]),
        );
        assert_eq!(r[0]["error"], error);
        assert!(c.refusal_hints().next().is_none());
    }

    let (mut c, mut brain, _) = off_target_session(windows, Mode::Background, "off_target_window");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 99},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t9", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["error"], "no_frame_mapping");
    assert_eq!(r[1]["error"], "stale_target");
    assert!(c.refusal_hints().next().is_none());

    c.cfg.scope = CaptureScope::FullScreen { display: 1 };
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c3", "line": "press return", "frame_seq": 1}]),
    );
    assert_eq!(r[0]["error"], "no_target_app");
    assert!(c.refusal_hints().next().is_none());
}

#[test]
fn interactive_confirm_handler_and_pending_confirms_with_fail_closed_escape() {
    use freefall_client_core::ConfirmDecision;
    use std::cell::RefCell;
    use std::rc::Rc;

    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    c.cfg.confirm_countdown_s = 3.0;
    let seen = Rc::new(RefCell::new(Vec::<(String, f64)>::new()));
    let seen_cb = seen.clone();
    c.set_confirm_handler(Box::new(move |req: &ConfirmRequest, wait_s: f64| {
        seen_cb.borrow_mut().push((req.confirm_id.clone(), wait_s));
        if req.confirm_id == "imm" {
            ConfirmDecision::Respond(true)
        } else {
            ConfirmDecision::Pending
        }
    }));

    // Immediate interactive approval with 60 s capped to 3 s.
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "imm", "cmd_id": "c1", "summary": "send email", "countdown_s": 60.0}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "imm", "approved": true})
    );
    assert_eq!(seen.borrow()[0], ("imm".to_string(), 3.0));

    // Pending confirmation: nothing sent until UI calls send_confirm_reply.
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "pill1", "cmd_id": "c2", "summary": "delete file", "countdown_s": 2.0}),
    );
    c.pump(T).unwrap();
    assert!(brain.idle());
    assert_eq!(c.pending_confirms(), ["pill1"]);
    assert_eq!(seen.borrow()[1], ("pill1".to_string(), 2.0));
    c.send_confirm_reply("pill1", true).unwrap();
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "pill1", "approved": true})
    );
    assert!(c.pending_confirms().is_empty());

    // Pending confirmation when user presses Esc twice: auto-denied before NACK.
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "pill2", "summary": "quit app", "countdown_s": 10.0}),
    );
    c.pump(T).unwrap();
    assert_eq!(c.pending_confirms(), ["pill2"]);
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.2)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "pill2", "approved": false})
    );
    assert_eq!(brain.expect(ev::INPUT_NACK)["scope"], json!("escape"));
    assert!(c.pending_confirms().is_empty());
}

#[test]
fn session_observer_receives_all_brain_events_and_voice_out_frames() {
    use freefall_client_core::SessionObserver;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Log {
        events: Vec<String>,
        voice_chunks: Vec<(u32, Vec<u8>)>,
    }

    struct Recorder(Rc<RefCell<Log>>);

    impl SessionObserver for Recorder {
        fn on_label_updated(&mut self, l: &LabelUpdated) {
            self.0.borrow_mut().events.push(format!("label:{}", l.label));
        }
        fn on_safety_started(&mut self, e: &SafetyEvent) {
            self.0.borrow_mut().events.push(format!("safety_started:{}", e.cmd_id));
        }
        fn on_safety_finished(&mut self, e: &SafetyEvent) {
            self.0.borrow_mut().events.push(format!("safety_finished:{}", e.cmd_id));
        }
        fn on_confirm_request(&mut self, r: &ConfirmRequest, wait_s: f64) {
            self.0
                .borrow_mut()
                .events
                .push(format!("confirm:{}:{wait_s}", r.confirm_id));
        }
        fn on_ink_draw(&mut self, i: &InkDraw) {
            self.0.borrow_mut().events.push(format!("ink:{:?}", i.shape));
        }
        fn on_say(&mut self, s: &Say) {
            self.0.borrow_mut().events.push(format!("say:{}", s.text));
        }
        fn on_task_updated(&mut self, t: &TaskUpdated) {
            self.0
                .borrow_mut()
                .events
                .push(format!("task:{}:{}", t.task_id, t.state));
        }
        fn on_clock_report(&mut self, r: &ClockReport) {
            self.0.borrow_mut().events.push(format!("clock:{}", r.cmd_id));
        }
        fn on_live_state(&mut self, l: &LiveState) {
            self.0.borrow_mut().events.push(format!("live_state:{}", l.on));
        }
        fn on_live_transcript(&mut self, t: &LiveTranscript) {
            self.0.borrow_mut().events.push(format!("live_tx:{}", t.text));
        }
        fn on_live_activity(&mut self, a: &LiveActivity) {
            self.0.borrow_mut().events.push(format!("live_act:{:?}", a.interrupted));
        }
        fn on_voice_out(&mut self, _ts: f64, seq: u32, pcm: &[u8]) {
            self.0.borrow_mut().voice_chunks.push((seq, pcm.to_vec()));
        }
        fn on_error(&mut self, e: &ErrorEvent) {
            self.0.borrow_mut().events.push(format!("error:{}", e.code));
        }
    }

    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let log = Rc::new(RefCell::new(Log::default()));
    c.set_observer(Box::new(Recorder(log.clone())));

    brain.say(ev::LABEL_UPDATED, json!({"label": "Thinking"}));
    brain.say(
        ev::SAFETY_STARTED,
        json!({"cmd_id": "c1", "target": {"x": 100, "y": 200}, "frame_seq": 1}),
    );
    brain.say(
        ev::SAFETY_FINISHED,
        json!({"cmd_id": "c1", "outcome": "allow", "risk": 0.1}),
    );
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "k1", "summary": "delete", "countdown_s": 60}),
    );
    brain.say(
        ev::INK_DRAW,
        json!({"shape": "rect", "params": {"x": 1, "y": 2, "w": 3, "h": 4}}),
    );
    brain.say(ev::SAY, json!({"text": "Done"}));
    brain.say(
        ev::TASK_UPDATED,
        json!({"task_id": 7, "state": "active", "title": "go", "origin": "user"}),
    );
    brain.say(ev::CLOCK_REPORT, json!({"cmd_id": "c1", "obs": 10.0, "inf": 250.0}));
    brain.say(
        ev::LIVE_STATE,
        json!({"on": true, "provider": "gemini-live:gemini-live-1", "fps": 1.0, "audio_rate": 24000}),
    );
    brain.say(
        ev::LIVE_TRANSCRIPT,
        json!({"role": "agent", "text": "Opening search", "final": false}),
    );
    brain.say(
        ev::LIVE_ACTIVITY,
        json!({"who": "agent", "active": false, "interrupted": true}),
    );
    brain.say(ev::ERROR, json!({"code": "audio", "message": "No key"}));
    brain
        .0
        .send_binary(media::encode(media::MediaKind::VoiceOut, 2.5, 9, &[1, 2, 3, 4]))
        .unwrap();

    for _ in 0..13 {
        c.pump(T).unwrap();
    }
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "k1", "approved": false}),
        "headless policy still denies automatically when no ConfirmHandler is set"
    );
    assert_eq!(
        log.borrow().events,
        [
            "label:Thinking",
            "safety_started:c1",
            "safety_finished:c1",
            "confirm:k1:10",
            "ink:Rect",
            "say:Done",
            "task:7:active",
            "clock:c1",
            "live_state:true",
            "live_tx:Opening search",
            "live_act:Some(true)",
            "error:audio",
        ]
    );
    assert_eq!(log.borrow().voice_chunks, vec![(9, vec![1, 2, 3, 4])]);

    // After Esc twice, voice_out frames are silenced.
    c.on_user_event(esc(1.0)).unwrap();
    c.on_user_event(esc(1.2)).unwrap();
    brain.expect(ev::INPUT_NACK);
    brain
        .0
        .send_binary(media::encode(media::MediaKind::VoiceOut, 3.0, 10, &[9, 9]))
        .unwrap();
    c.pump(T).unwrap();
    assert_eq!(log.borrow().voice_chunks.len(), 1);
}

#[test]
fn client_sends_all_full_capability_events_and_respects_private_state_guard() {
    let (client_end, brain_end) = mem_pair();
    let (backends, _) = fakes::backends(Some(APP));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::DryRun;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    cfg.confirmations = false;
    cfg.app_notes = false;
    cfg.capabilities = Some(Capabilities::desktop(true, true, true, true));

    let mut brain = Brain(brain_end);
    brain.say(
        ev::SESSION_CREATED,
        json!({"session": "s_1", "brain": "freefall/0.3", "routines": true}),
    );
    let mut c = Client::new(cfg, client_end, backends);
    let created = c.start(T).unwrap();
    assert_eq!(created.routines, Some(true));
    let create = brain.expect(ev::SESSION_CREATE);
    assert_eq!(create["capture"], json!("app"));
    assert_eq!(create["confirmations"], json!(false));
    assert_eq!(create["app_notes"], json!(false));
    // Private mode excludes draw.visible while keeping draw and routines.
    assert_eq!(
        create["capabilities"],
        json!(["ax.query", "ax.elements", "live", "voice.out", "draw", "routines"])
    );

    // Audio chunk + audio end (with and without pointer).
    let pcm = vec![0x10u8, 0x20, 0x30, 0x40];
    assert_eq!(c.send_audio_chunk(&pcm).unwrap(), 1);
    let raw = match brain.0.recv(T).unwrap().unwrap() {
        Incoming::Binary(b) => b,
        other => panic!("{other:?}"),
    };
    let (kind, _ts, seq, payload) = media::decode(&raw).unwrap();
    assert_eq!((kind, seq, payload), (media::MediaKind::AudioIn, 1, pcm.as_slice()));

    c.send_audio_end(None).unwrap();
    assert_eq!(brain.expect(ev::INPUT_AUDIO_END), json!({}));
    c.send_audio_end(Some(Point { x: 100.4, y: 200.6 })).unwrap();
    assert_eq!(
        brain.expect(ev::INPUT_AUDIO_END),
        json!({"pointer": {"x": 100.0, "y": 201.0}})
    );

    // Draw events.
    c.send_draw_event(&DrawEvent::dismissed(vec!["box_1".into()], true))
        .unwrap();
    assert_eq!(
        brain.expect(ev::DRAW_EVENT),
        json!({"kind": "dismissed", "ids": ["box_1"], "by": "user"})
    );

    // Live start/stop.
    c.send_live_start(Some(DEFAULT_LIVE_PROVIDER), Some(true)).unwrap();
    assert_eq!(
        brain.expect(ev::LIVE_START),
        json!({"provider": DEFAULT_LIVE_PROVIDER, "speak": true})
    );
    c.send_live_stop().unwrap();
    assert_eq!(brain.expect(ev::LIVE_STOP), json!({}));

    // Memory capped at MAX_MEMORY_CHARS.
    c.send_memory_set(&"a".repeat(MAX_MEMORY_CHARS + 20)).unwrap();
    assert_eq!(
        brain.expect(ev::MEMORY_SET)["text"].as_str().unwrap().chars().count(),
        MAX_MEMORY_CHARS
    );

    // Routines set (valid + invalid).
    let routine = Routine {
        name: "export".into(),
        plan: RoutinePlan {
            request: "Export report".into(),
            target: "FixtureApp".into(),
            steps: vec![RoutineStep::press("button", "Export")],
        },
    };
    c.send_routines_set(vec![routine.clone()]).unwrap();
    assert_eq!(brain.expect(ev::ROUTINES_SET)["routines"][0]["name"], json!("export"));
    assert!(c.send_routines_set(vec![routine; MAX_ROUTINES + 1]).is_err());

    // Answer insert sanitizes controls/bidi and drops empty.
    assert!(!c.send_answer_insert(" \n\u{200B} ").unwrap());
    assert!(c.send_answer_insert("Hello\n\t\u{202E}world").unwrap());
    assert_eq!(brain.expect(ev::ANSWER_INSERT), json!({"text": "Hello world"}));

    // Task actions.
    c.send_task_activate(42i64).unwrap();
    assert_eq!(brain.expect(ev::TASK_ACTIVATE), json!({"task_id": 42}));
    c.send_task_dismiss("t_2").unwrap();
    assert_eq!(brain.expect(ev::TASK_DISMISS), json!({"task_id": "t_2"}));
    c.send_task_finish(42i64).unwrap();
    assert_eq!(brain.expect(ev::TASK_FINISH), json!({"task_id": 42}));

    // Full client.state strips foreign app name/bundle in Private mode.
    let mut foreign = ClientState::new(vec![], Some("OtherApp".into()), Point { x: 5.0, y: 6.0 });
    foreign.frontmost_bundle = Some("com.other.app".into());
    foreign.frames_held = Some("passwordField".into());
    foreign.frames_held_since = Some(1.25);
    foreign.ax_focus = Some(AxFocus {
        role: "button".into(),
        title: "Save".into(),
        context: None,
        after_cmd: Some("c1".into()),
    });
    c.send_client_state(&foreign).unwrap();
    let sent = brain.expect(ev::CLIENT_STATE);
    assert_eq!(sent["frontmost_app"], Value::Null);
    assert!(sent.get("frontmost_bundle").is_none());
    assert_eq!(sent["frames_held"], json!("passwordField"));
    assert_eq!(sent["ax_focus"]["role"], json!("button"));

    // Matching target keeps app name and bundle.
    let mut own = foreign;
    own.frontmost_app = Some("FixtureApp".into());
    own.frontmost_bundle = Some("com.fixture.app".into());
    c.send_client_state(&own).unwrap();
    let sent = brain.expect(ev::CLIENT_STATE);
    assert_eq!(sent["frontmost_app"], json!("FixtureApp"));
    assert_eq!(sent["frontmost_bundle"], json!("com.fixture.app"));
}

#[test]
fn desktop_drive_consent_and_assistive_pointer_tolerance_work_end_to_end() {
    use freefall_client_core::runner::parse_args_with_consent;
    use freefall_client_core::safety::PointerTolerance;

    // Headless parse_args refuses drive; explicit desktop consent allows it.
    let drive_args: Vec<String> = ["--mode", "drive"].iter().map(|s| s.to_string()).collect();
    assert!(freefall_client_core::runner::parse_args(&drive_args).is_err());
    assert_eq!(parse_args_with_consent(&drive_args, true).unwrap().mode, Mode::Drive);

    let (client_end, brain_end) = mem_pair();
    let (backends, _h) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-windows/0.3").with_drive_consent(true);
    cfg.pointer_tolerance = PointerTolerance::Assistive;
    let mut brain = Brain(brain_end);
    brain.say(ev::SESSION_CREATED, json!({"session": "s_1", "brain": "freefall/0.3"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create = brain.expect(ev::SESSION_CREATE);
    assert_eq!(create["mode"], json!("drive"));
    assert_eq!(create["drive_consent"], json!(true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}

    // Hold a key so the agent is busy in Drive mode.
    command(&mut brain, &mut c, json!([cmd("c1", "hold shift")]));

    // 40 pt drift across 10 events in 0.4 s is ignored under Assistive tolerance.
    for i in 0..10 {
        let ev = UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t: 10.0 + i as f64 * 0.04,
        };
        assert_eq!(
            c.on_user_event_at(
                ev,
                Some(Point {
                    x: 100.0 + i as f64 * 4.0,
                    y: 100.0
                })
            )
            .unwrap(),
            Decision::Ignore
        );
    }
    assert!(brain.idle());

    // Deliberate 60 pt move triggers Interrupt and releases shift.
    let ev = UserEvent {
        kind: UserEventKind::MouseMove,
        tag: 0,
        t: 10.45,
    };
    assert_eq!(
        c.on_user_event_at(ev, Some(Point { x: 170.0, y: 100.0 })).unwrap(),
        Decision::Interrupt
    );
    let nack = brain.expect(ev::INPUT_NACK);
    assert_eq!(nack["scope"], json!("user-input"));
    assert_eq!(nack["released"], json!(["shift"]));
}

#[test]
fn wait_queue_advances_under_continuous_voice_out_and_live_text_traffic() {
    use freefall_client_core::SessionObserver;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Counter {
        voice: Rc<RefCell<usize>>,
        transcripts: Rc<RefCell<usize>>,
    }
    impl SessionObserver for Counter {
        fn on_voice_out(&mut self, _ts: f64, _seq: u32, _pcm: &[u8]) {
            *self.voice.borrow_mut() += 1;
        }
        fn on_live_transcript(&mut self, _t: &LiveTranscript) {
            *self.transcripts.borrow_mut() += 1;
        }
    }

    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let voice = Rc::new(RefCell::new(0usize));
    let transcripts = Rc::new(RefCell::new(0usize));
    c.set_observer(Box::new(Counter {
        voice: voice.clone(),
        transcripts: transcripts.clone(),
    }));

    let line = |id: &str, l: &str| json!({"cmd_id": id, "line": l});
    brain.say(
        ev::COMMANDS,
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 60"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(brain.expect(ev::COMMAND_RESULTS)["results"][0]["cmd_id"], json!("c1"));

    // Stream continuous VoiceOut frames and live.transcript messages across the 60 ms wait
    // so recv() always returns Some(...) and never hits the None timeout branch.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut seq = 1u32;
    while c.results.len() < 3 && Instant::now() < deadline {
        brain
            .0
            .send_binary(media::encode(
                media::MediaKind::VoiceOut,
                seq as f64 * 0.01,
                seq,
                &[1, 2],
            ))
            .unwrap();
        brain.say(
            ev::LIVE_TRANSCRIPT,
            json!({"role": "agent", "text": format!("chunk {seq}"), "final": false}),
        );
        seq += 1;
        std::thread::sleep(Duration::from_millis(10));
        c.pump(Duration::from_millis(50)).unwrap();
        c.pump(Duration::from_millis(50)).unwrap();
    }
    assert_eq!(c.results.len(), 3, "wait queue must not starve under Live traffic");
    assert_eq!(c.results[1].cmd_id, "c2");
    assert_eq!(c.results[2].cmd_id, "c3");
    let results = brain.expect(ev::COMMAND_RESULTS)["results"].clone();
    assert_eq!(results[0]["cmd_id"], json!("c2"));
    assert_eq!(results[1]["cmd_id"], json!("c3"));
    assert!(*voice.borrow() > 0);
    assert!(*transcripts.borrow() > 0);
}

#[test]
fn unverified_brain_fails_closed_on_all_post_failure_calls() {
    use freefall_client_core::SessionObserver;
    use freefall_client_core::session::NOT_OURS;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Trap(Rc<RefCell<usize>>);
    impl SessionObserver for Trap {
        fn on_confirm_request(&mut self, _: &ConfirmRequest, _: f64) {
            *self.0.borrow_mut() += 1;
        }
        fn on_voice_out(&mut self, _: f64, _: u32, _: &[u8]) {
            *self.0.borrow_mut() += 1;
        }
        fn on_say(&mut self, _: &Say) {
            *self.0.borrow_mut() += 1;
        }
    }

    let (client_end, brain_end) = mem_pair();
    let (backends, h) = fakes::backends(Some(APP));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.owner_token = Some("a".repeat(64));
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    // Spoofed brain replies without a valid owner_proof.
    brain.say(ev::SESSION_CREATED, json!({"session": "s_spoof", "brain": "evil"}));

    let mut c = Client::new(cfg, client_end, backends);
    let obs_hits = Rc::new(RefCell::new(0usize));
    c.set_observer(Box::new(Trap(obs_hits.clone())));

    assert_eq!(c.start(T).unwrap_err(), NOT_OURS);
    brain.expect(ev::SESSION_CREATE);

    // Every outgoing call fails closed and sends nothing.
    assert_eq!(c.capture_once().unwrap_err(), NOT_OURS);
    assert_eq!(c.send_text("hi").unwrap_err(), NOT_OURS);
    assert_eq!(c.send_audio_chunk(&[1, 2, 3, 4]).unwrap_err(), NOT_OURS);
    assert_eq!(c.send_audio_end(None).unwrap_err(), NOT_OURS);
    assert_eq!(c.send_live_start(None, None).unwrap_err(), NOT_OURS);
    assert_eq!(c.send_answer_insert("hello").unwrap_err(), NOT_OURS);
    assert_eq!(c.publish_live_state().unwrap_err(), NOT_OURS);
    assert_eq!(
        c.send_state(vec![], Point { x: 0.0, y: 0.0 }, None).unwrap_err(),
        NOT_OURS
    );

    // Incoming commands, queries, confirms, and voice_out are never acted on.
    brain.say(
        ev::COMMANDS,
        json!({"cmds": [{"cmd_id": "c1", "line": "click 10 10", "mode": "background"}]}),
    );
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "k1", "summary": "delete", "countdown_s": 5}),
    );
    brain.say(ev::AX_QUERY, json!({"query_id": "q1"}));
    brain
        .0
        .send_binary(media::encode(media::MediaKind::VoiceOut, 1.0, 1, &[5, 6]))
        .unwrap();
    assert_eq!(c.pump(T).unwrap_err(), NOT_OURS);

    assert!(brain.idle(), "nothing leaves the client after failed verification");
    assert_eq!(*h.grabs.borrow(), 0);
    assert!(h.posted.borrow().is_empty());
    assert!(h.ax_reads.borrow().is_empty());
    assert_eq!(*obs_hits.borrow(), 0);
}

#[test]
fn private_mode_strips_draw_visible_and_stopped_session_suppresses_confirm_observer() {
    use freefall_client_core::SessionObserver;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct ConfirmSpy(Rc<RefCell<usize>>);
    impl SessionObserver for ConfirmSpy {
        fn on_confirm_request(&mut self, _: &ConfirmRequest, _: f64) {
            *self.0.borrow_mut() += 1;
        }
    }

    let (client_end, brain_end) = mem_pair();
    let (backends, _) = fakes::backends(Some(APP));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    // Caller mistakenly sets draw_visible = true with Private capture scope.
    cfg.capabilities = Some(Capabilities {
        ax_query: true,
        ax_elements: true,
        live: true,
        voice_out: true,
        draw: true,
        draw_visible: true,
        routines: false,
    });
    let mut brain = Brain(brain_end);
    brain.say(ev::SESSION_CREATED, json!({"session": "s_1", "brain": "freefall/0.3"}));
    let mut c = Client::new(cfg, client_end, backends);
    let spy_hits = Rc::new(RefCell::new(0usize));
    c.set_observer(Box::new(ConfirmSpy(spy_hits.clone())));
    c.start(T).unwrap();

    let caps = brain.expect(ev::SESSION_CREATE)["capabilities"].clone();
    assert_eq!(caps, json!(["ax.query", "ax.elements", "live", "voice.out", "draw"]));

    // Stop the session via Esc twice, then receive confirm.request: auto-denied without observer UI trigger.
    c.on_user_event(esc(1.0)).unwrap();
    c.on_user_event(esc(1.2)).unwrap();
    brain.expect(ev::INPUT_NACK);
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "after_stop", "summary": "send", "countdown_s": 10}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "after_stop", "approved": false})
    );
    assert_eq!(*spy_hits.borrow(), 0, "stopped session must not pop up confirm UI");
}

#[test]
fn unbound_background_backend_runs_pointer_commands_and_rejects_elements() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use freefall_client_core::backend::Input;
    use freefall_client_core::plan::PlannedEvent;
    use freefall_client_core::privacy::TargetBinding;

    struct DynamicBgInput(Rc<RefCell<Vec<usize>>>);

    impl Input for DynamicBgInput {
        fn name(&self) -> &'static str {
            "dynamic-bg"
        }

        fn supports_unbound_background(&self) -> bool {
            true
        }

        fn post(
            &mut self,
            events: &[PlannedEvent],
            mode: Mode,
            target: Option<TargetBinding>,
        ) -> Result<&'static str, String> {
            assert_eq!(mode, Mode::Background);
            assert!(target.is_none());
            self.0.borrow_mut().push(events.len());
            Ok("pid-events")
        }
    }

    let posted = Rc::new(RefCell::new(Vec::new()));
    let (client_end, brain_end) = mem_pair();
    let (mut backends, _) = fakes::backends(None);
    backends.input = Box::new(DynamicBgInput(posted.clone()));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::FullScreen { display: 1 };
    let mut brain = Brain(brain_end);
    brain.say(ev::SESSION_CREATED, json!({"session": "s_1", "brain": "freefall/0.3"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect(ev::SESSION_CREATE);
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect(ev::FRAME_META);

    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 100 200 left", "frame_seq": 1},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true));
    assert_eq!(r[0]["observed"]["via"], json!("pid-events"));
    assert_eq!(r[1]["ok"], json!(false));
    assert_eq!(r[1]["error"], json!("no_target_app"));
    assert_eq!(posted.borrow().as_slice(), &[3]);
}
