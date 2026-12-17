//! The brain side of the protocol against `protocol/freefall-protocol.v1.json`:
//! every client-to-brain example decodes through `ClientEvent::decode` (for
//! each of its events) and round-trips, each received type accepts an object
//! with every property of its schema (the types reject unknown fields, so a
//! missing field fails here), and the brain-to-client types do the same.

use std::path::PathBuf;

use freefall_protocol::brain::*;
use freefall_protocol::media::{self, HEADER_BYTES, MediaFrame, MediaKind};
use freefall_protocol::{
    ALL_CAPABILITIES, BRAIN_TO_CLIENT, BrainEvent, CAPABILITIES, CLIENT_TO_BRAIN, Capabilities,
    DESKTOP_BASE_CAPABILITIES,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

fn spec() -> Value {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    loop {
        let p = dir.join("protocol/freefall-protocol.v1.json");
        if p.is_file() {
            return serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        }
        assert!(dir.pop(), "protocol/freefall-protocol.v1.json not found");
    }
}

fn strip_nulls(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), strip_nulls(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(strip_nulls).collect()),
        other => other.clone(),
    }
}

/// Numbers compare by value: 1 and 1.0 are the same field value.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same(v, w)),
        _ => a == b,
    }
}

fn resolve<'a>(spec: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(r) => &spec["$defs"][r.trim_start_matches("#/$defs/")],
        None => schema,
    }
}

/// A value with every property of `schema` set: the first enum value, the
/// first non-null type, arrays at their minimum length (at least one item).
fn full(spec: &Value, schema: &Value) -> Value {
    let s = resolve(spec, schema);
    if let Some(e) = s.get("enum").and_then(Value::as_array) {
        return e[0].clone();
    }
    let ty = match &s["type"] {
        Value::String(t) => t.clone(),
        Value::Array(ts) => ts
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .unwrap()
            .to_string(),
        _ if s.get("properties").is_some() => "object".into(),
        _ if s.get("oneOf").and_then(Value::as_array).is_some() => {
            return full(spec, &s["oneOf"].as_array().unwrap()[0]);
        }
        other => panic!("no type in {s} ({other})"),
    };
    match ty.as_str() {
        "string" => json!("x"),
        "integer" => json!(s.get("minimum").and_then(Value::as_i64).unwrap_or(0).max(1)),
        "number" => json!(1.0),
        "boolean" => json!(true),
        "array" => {
            let n = s.get("minItems").and_then(Value::as_u64).unwrap_or(1).max(1);
            Value::Array((0..n).map(|_| full(spec, &s["items"])).collect())
        }
        "object" => Value::Object(
            s.get("properties")
                .and_then(Value::as_object)
                .map(|p| p.iter().map(|(k, v)| (k.clone(), full(spec, v))).collect())
                .unwrap_or_default(),
        ),
        other => panic!("type {other}"),
    }
}

fn roundtrip<T: DeserializeOwned + Serialize>(def: &str, example: &Value) {
    let t: T = serde_json::from_value(example.clone()).unwrap_or_else(|e| panic!("{def} {example}: {e}"));
    let back = serde_json::to_value(&t).unwrap();
    assert!(
        same(&strip_nulls(&back), &strip_nulls(example)),
        "{def}: {example} came back as {back}"
    );
}

fn props(spec: &Value, def: &str) -> Vec<String> {
    spec["$defs"][def]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

/// Every property decodes, and what the type writes back is in the schema.
fn every_field<T: DeserializeOwned + Serialize>(spec: &Value, def: &str) {
    let obj = full(spec, &spec["$defs"][def]);
    let t: T = serde_json::from_value(obj.clone()).unwrap_or_else(|e| panic!("{def} with every field {obj}: {e}"));
    let back = serde_json::to_value(&t).unwrap();
    let keys: Vec<&String> = back.as_object().unwrap().keys().collect();
    let allowed = props(spec, def);
    for k in &keys {
        assert!(allowed.contains(k), "{def}: writes {k}, not in the spec");
    }
    assert_eq!(keys.len(), allowed.len(), "{def}: {keys:?} vs {allowed:?}");
}

fn check<T: DeserializeOwned + Serialize>(spec: &Value, def: &str) {
    for ex in spec["$defs"][def]["examples"].as_array().into_iter().flatten() {
        roundtrip::<T>(def, ex);
    }
    every_field::<T>(spec, def);
}

#[test]
fn every_client_example_decodes_for_each_of_its_events() {
    let s = spec();
    let mut seen = vec![];
    for (def, d) in s["$defs"].as_object().unwrap() {
        if d["x-direction"] != "client-to-brain" {
            continue;
        }
        for name in d["x-events"].as_array().into_iter().flatten() {
            let name = name.as_str().unwrap();
            seen.push(name.to_string());
            let examples = d["examples"].as_array().unwrap();
            assert!(!examples.is_empty(), "{def} has no example");
            for ex in examples {
                let e = ClientEvent::decode(name, ex.clone()).unwrap_or_else(|e| panic!("{def} as {name}: {e}"));
                assert_eq!(e.kind(), name);
            }
            // Every property at once, as one event.
            let obj = full(&s, d);
            ClientEvent::decode(name, obj.clone()).unwrap_or_else(|e| panic!("{def} as {name} with {obj}: {e}"));
        }
    }
    seen.sort();
    let mut all: Vec<String> = CLIENT_TO_BRAIN.iter().map(|e| e.to_string()).collect();
    all.sort();
    assert_eq!(seen, all);
}

#[test]
fn client_payloads_round_trip_with_every_field() {
    let s = spec();
    check::<SessionCreate>(&s, "SessionCreate");
    check::<Display>(&s, "Display");
    check::<InputTextAppend>(&s, "InputTextAppend");
    check::<Empty>(&s, "Empty");
    check::<CommandResults>(&s, "CommandResults");
    check::<CommandResult>(&s, "CommandResult");
    check::<InputNack>(&s, "InputNack");
    check::<TaskAction>(&s, "TaskAction");
    check::<ConfirmReply>(&s, "ConfirmReply");
    check::<ClientState>(&s, "ClientState");
    check::<FrameMeta>(&s, "FrameMeta");
    check::<LiveStart>(&s, "LiveStart");
    check::<AxElement>(&s, "AXElement");
    check::<AxElements>(&s, "AXElements");
    check::<AxResult>(&s, "AXResult");
    check::<MemorySet>(&s, "MemorySet");
    check::<RoutinesSet>(&s, "RoutinesSet");
    check::<RoutinePlan>(&s, "RoutinePlan");
    check::<RoutineStep>(&s, "RoutineStep");
    check::<AnswerInsert>(&s, "AnswerInsert");
    check::<DrawEvent>(&s, "DrawEvent");
}

#[test]
fn brain_payloads_round_trip_with_every_field() {
    let s = spec();
    check::<freefall_protocol::SessionCreated>(&s, "SessionCreated");
    check::<freefall_protocol::LabelUpdated>(&s, "LabelUpdated");
    check::<freefall_protocol::Commands>(&s, "Commands");
    check::<freefall_protocol::WireCommand>(&s, "WireCommand");
    check::<SafetyEvent>(&s, "SafetyEvent");
    check::<freefall_protocol::ConfirmRequest>(&s, "ConfirmRequest");
    check::<InkDraw>(&s, "InkDraw");
    check::<freefall_protocol::Say>(&s, "Say");
    check::<freefall_protocol::TaskUpdated>(&s, "TaskUpdated");
    check::<ClockReport>(&s, "ClockReport");
    check::<freefall_protocol::ErrorEvent>(&s, "Error");
    check::<LiveState>(&s, "LiveState");
    check::<LiveTranscript>(&s, "LiveTranscript");
    check::<LiveActivity>(&s, "LiveActivity");
    check::<freefall_protocol::AxQuery>(&s, "AXQuery");
}

#[test]
fn every_brain_example_parses_into_its_typed_variant() {
    let s = spec();
    let mut seen = Vec::new();
    for (def, d) in s["$defs"].as_object().unwrap() {
        if d["x-direction"] != "brain-to-client" {
            continue;
        }
        for name in d["x-events"].as_array().into_iter().flatten() {
            let name = name.as_str().unwrap();
            seen.push(name.to_string());
            let examples = d["examples"].as_array().unwrap();
            assert!(!examples.is_empty(), "{def} has no example");
            for ex in examples {
                let env = json!({"type": name, "id": "evt_1", "session": "s_1", "ts": 1.0, "data": ex});
                let parsed = BrainEvent::parse(&env.to_string()).unwrap_or_else(|e| panic!("{def} as {name}: {e}"));
                assert_eq!(parsed.kind(), name);
            }
            let obj = full(&s, d);
            let env = json!({"type": name, "id": "evt_2", "session": "s_1", "ts": 2.0, "data": obj});
            let parsed =
                BrainEvent::parse(&env.to_string()).unwrap_or_else(|e| panic!("{def} as {name} full {obj}: {e}"));
            assert_eq!(parsed.kind(), name);
        }
    }
    seen.sort();
    let mut all: Vec<String> = BRAIN_TO_CLIENT.iter().map(|e| e.to_string()).collect();
    all.sort();
    assert_eq!(seen, all);
}

#[test]
fn media_kinds_header_and_capabilities_match_spec() {
    let s = spec();
    assert_eq!(s["x-media"]["header_bytes"], json!(HEADER_BYTES));
    assert_eq!(s["x-media"]["header_struct"], json!(">BdI"));
    let kinds = s["x-media"]["kinds"].as_object().unwrap();
    for kind in [MediaKind::ScreenFrame, MediaKind::AudioIn, MediaKind::VoiceOut] {
        let key = kind.as_byte().to_string();
        assert_eq!(kinds[&key]["name"], json!(kind.wire_name()));
        let frame = MediaFrame::new(kind, 1.5, 99, vec![1, 2, 3, 4]);
        let wire = frame.encode();
        assert_eq!(wire.len(), HEADER_BYTES + 4);
        assert_eq!(media::decode(&wire).unwrap(), (kind, 1.5, 99, &[1u8, 2, 3, 4][..]));
        assert_eq!(MediaFrame::decode(&wire).unwrap(), frame);
    }

    let spec_caps: Vec<&str> = s["x-capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(spec_caps, ALL_CAPABILITIES);
    for c in CAPABILITIES.iter().chain(DESKTOP_BASE_CAPABILITIES.iter()) {
        assert!(spec_caps.contains(c), "missing {c}");
    }
    assert_eq!(
        Capabilities::desktop(true, true, false, true).to_wire(),
        ALL_CAPABILITIES
    );
}

#[test]
fn input_audio_end_accepts_empty_and_optional_pointer() {
    let empty = ClientEvent::decode("input.audio.end", json!({})).unwrap();
    assert_eq!(empty, ClientEvent::InputAudioEnd(InputAudioEnd::empty()));
    let with_ptr = ClientEvent::decode("input.audio.end", json!({"pointer": {"x": 120.0, "y": 240.0}})).unwrap();
    assert_eq!(
        with_ptr,
        ClientEvent::InputAudioEnd(InputAudioEnd::at_pointer(120.0, 240.0))
    );
    assert!(ClientEvent::decode("input.audio.end", json!({"bogus": 1})).is_err());
}

#[test]
fn unknown_fields_and_wrong_directions_are_refused() {
    let bad = ClientEvent::decode(
        "confirm.reply",
        json!({"confirm_id": "1", "approved": true, "extra": 1}),
    );
    assert!(bad.is_err());
    assert!(ClientEvent::decode("say", json!({"text": "hi"})).is_err());
    assert!(ClientEvent::decode("no.such.event", json!({})).is_err());
    assert!(ClientEvent::decode("live.stop", json!({"x": 1})).is_err());
    let task = ClientEvent::decode("task.finish", json!({"task_id": "7"})).unwrap();
    assert_eq!(
        task,
        ClientEvent::TaskFinish(TaskAction {
            task_id: TaskId::Str("7".into())
        })
    );
}

#[test]
fn frames_parse_and_encode() {
    let text = r#"{"type":"input.text.append","id":"evt_1","session":null,"ts":1.5,"data":{"text":"hi"}}"#;
    let inc = Incoming::parse(text).unwrap();
    assert_eq!(inc.id.as_deref(), Some("evt_1"));
    assert_eq!(inc.ts, 1.5);
    assert!(matches!(inc.event, ClientEvent::InputTextAppend(ref t) if t.text == "hi"));
    assert!(Incoming::parse(r#"{"type":"say","data":{"text":"x"}}"#).is_err());

    let out = encode_brain(
        "computer.safety.finished",
        "evt_2",
        "s1",
        2.0,
        &SafetyEvent {
            cmd_id: "0001".into(),
            risk: Some(0.1),
            outcome: Some(SafetyOutcome::Allow),
            reason: None,
            target: None,
            frame_seq: None,
            withdrawn: None,
        },
    )
    .unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let mut want = Map::new();
    want.insert("cmd_id".into(), json!("0001"));
    want.insert("risk".into(), json!(0.1));
    want.insert("outcome".into(), json!("allow"));
    assert_eq!(v["data"], Value::Object(want));
    assert_eq!(v["session"], "s1");
    for kind in BRAIN_TO_CLIENT {
        assert!(encode_brain(kind, "i", "s", 0.0, &json!({})).is_ok());
    }
    assert!(encode_brain("session.create", "i", "s", 0.0, &json!({})).is_err());
}
