use super::*;
use crate::live::tests::{request, wait_for_worker};
use serde_json::json;
use speech_runtime::{
    Policy, Scheduler, SessionId, TurnId,
    audio::{AudioReport, StreamStats},
    responder::ResponseError,
    turn::{Endpoint, Evidence, Observation},
};
use std::sync::mpsc::sync_channel;

#[test]
fn mili_is_explicit_mandarin_only_and_the_monitor_reports_the_actual_voice() {
    let mut settings = options();
    settings["tts_engine"] = json!("mili");
    for voice in [None, Some("suqing"), Some("linxi"), Some("luchuan")] {
        settings["mili_voice"] = json!(voice);
        let crate::live::Action::Realtime(config) =
            serde_json::from_value(settings.clone()).unwrap()
        else {
            panic!()
        };
        let selected = config
            .tts_engine
            .select(&config.speech_language, config.mili_voice)
            .unwrap();
        let synthesis::Voice::Mili(actual) = selected else {
            panic!("unexpected engine")
        };
        assert_eq!(actual.as_str(), voice.unwrap_or("suqing"));
        let context = json!(ReplyContext::new(&config));
        assert_eq!(context["tts_engine"], "mili");
        assert_eq!(context["mili_voice"], actual.as_str());
    }
    let mut host = Host::default();
    settings["speech_language"] = json!("en");
    assert_eq!(request(&mut host, settings.clone())["error"], "language");
    settings["mili_voice"] = json!("../custom.gguf");
    assert_eq!(request(&mut host, settings)["error"], "invalid_request");
    assert!(host.active.is_none());
    assert_eq!(fault(&Error::TtsSetup("mili_model".into())), "mili_model");
    assert_eq!(
        fault(&Error::Tts(speech_runtime::tts::TtsError::MiliInference)),
        "mili"
    );
}

#[test]
fn timing_keeps_the_committed_prompt_and_tts_failure_without_credentials() {
    use speech_runtime::{
        SegmentId,
        live::Stage,
        tts::{Boundary, TtsError},
    };
    let mut settings = options();
    settings["responder"] = json!("http");
    settings["endpoint"] = json!("https://example.org/v1/chat/completions?key=private");
    settings["model"] = json!("speech-model");
    let crate::live::Action::Realtime(options) = serde_json::from_value(settings).unwrap() else {
        panic!()
    };
    let selected = options.responder(&Default::default()).unwrap();
    let mut snapshot = Snapshot {
        monitor: Monitor::new(selected.context),
        ..Snapshot::default()
    };
    let request = RequestId::new(1, 1);
    for (at_ms, voiced, text, action) in [
        (0, true, "", Action::Wait),
        (90, true, "first", Action::Wait),
        (740, false, "actual user input", response(1)),
    ] {
        snapshot.update(LiveEvent::Decision {
            observation: Observation {
                voiced,
                at_ms,
                evidence: Evidence::Words,
                eou: false,
                replying: false,
            },
            request: Some(request),
            action,
            submitted_source_frames: None,
            text,
        });
    }
    for (stage, ms) in [
        (Stage::Request, 2),
        (Stage::FirstText, 42),
        (Stage::OutputReady, 60),
    ] {
        snapshot.update(LiveEvent::Stage {
            request,
            stage,
            elapsed: Duration::from_millis(ms),
        });
    }
    snapshot.update(LiveEvent::Delta {
        request,
        text: "Text",
    });
    snapshot.update(LiveEvent::Segment {
        request,
        segment: SegmentId(1),
        text: "Spoken",
        reason: Boundary::End,
        elapsed: Duration::from_millis(65),
    });
    snapshot.monitor.fail(&Error::Tts(TtsError::Native {
        operation: "synthesize_stream_words",
        status: 1,
    }));
    snapshot.finish();
    snapshot.update(LiveEvent::Delta {
        request,
        text: "late",
    });
    let data = json!(snapshot);
    assert!(!data.to_string().contains("private"));
    assert_eq!(data["monitor"]["context"]["origin"], "https://example.org");
    let turn = &data["monitor"]["turns"][0];
    assert_eq!(turn["input"], "actual user input");
    assert_eq!(turn["reply"], "Text");
    assert_eq!(turn["spoken"], "Spoken");
    assert_eq!(turn["endpoint_ms"], 650);
    assert_eq!(turn["asr_ms"], 100);
    assert_eq!(turn["offsets"]["first_text"], 42);
    assert_eq!(turn["status"], "failed");
    assert_eq!(turn["failed_segment"], 1);
    assert_eq!(turn["status_code"], 1);
    assert_eq!(turn["fault"], "tts_input");
    assert!(turn["first_pcm_ms"].is_null());
}

#[test]
fn diagnostics_bound_the_preview_and_ignore_late_stages_after_interruptions() {
    use speech_runtime::live::Stage;
    let mut monitor = Monitor::default();
    let long = "你好".repeat(4000);
    for id in 1..=15 {
        let request = RequestId::new(1, id);
        let mut decision = |action| {
            monitor.observe(&LiveEvent::Decision {
                observation: Observation {
                    at_ms: 0,
                    voiced: true,
                    evidence: Evidence::Words,
                    eou: false,
                    replying: false,
                },
                action,
                request: Some(request),
                text: &long,
                submitted_source_frames: None,
            })
        };
        decision(response(id));
        decision(Action::Interrupt);
        monitor.observe(&LiveEvent::Stage {
            request,
            stage: Stage::FirstRender,
            elapsed: Duration::from_millis(150),
        });
    }
    let view = json!(monitor);
    let turns = view["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 10);
    assert_eq!(turns[0]["number"], 6);
    assert!(
        turns
            .iter()
            .all(|turn| turn["input"].as_str().unwrap().len() <= 4096
                && turn["status"] == "interrupted"
                && turn["offsets"]["first_render"].is_null())
    );
}

fn options() -> Value {
    json!({
        "type":"realtime", "language":"zh-Hant", "speech_language":"zh",
        "device":null, "output_device":null, "terms":{"dictionary":"", "project":null},
        "responder":"echo", "reply":"fixed sample", "endpoint":"", "model":""
    })
}

fn responder(value: Value) -> Box<dyn Responder + Send> {
    let crate::live::Action::Realtime(options) = serde_json::from_value(value).unwrap() else {
        panic!()
    };
    options.responder(&Default::default()).unwrap().client
}

#[test]
fn native_realtime_strictly_validates_the_page_contract_and_redacts_faults() {
    let mut host = Host::default();
    for (field, value, expected) in [
        ("device", json!(12), "device"),
        ("output_device", json!(12), "device"),
        ("language", json!("private"), "language"),
        ("speech_language", json!("private"), "language"),
        ("api_key", json!("private"), "invalid_request"),
        ("responder", json!("private"), "invalid_request"),
    ] {
        let mut action = options();
        action[field] = value;
        let result = request(&mut host, action);
        assert_eq!(result["error"], expected);
        assert!(!result.to_string().contains("private"));
    }
    let mut action = options();
    action["responder"] = json!("fixed");
    action["reply"] = json!("   ");
    assert_eq!(request(&mut host, action)["error"], "text");
    for endpoint in [
        "https://private@example.org",
        "http://example.org/private",
        "private",
    ] {
        let mut action = options();
        action["responder"] = json!("http");
        action["model"] = json!("private");
        action["endpoint"] = json!(endpoint);
        assert_eq!(request(&mut host, action)["error"], "responder");
    }
    assert_eq!(
        fault(&Error::Responder(ResponseError::Transport(
            "private".into()
        ))),
        "responder"
    );
    let mut action = options();
    action["terms"]["dictionary"] = json!("private");
    assert_eq!(request(&mut host, action)["result"]["job"], 7);
    wait_for_worker(&host);
    let result = request(&mut host, json!({"type":"poll", "job":7}));
    assert_eq!(result["result"]["fault"], "dictionary");
    assert!(!result.to_string().contains("private"));
}

#[test]
fn only_the_exact_trusted_endpoint_can_read_a_process_key() {
    let trusted = "https://example.org/v1/chat/completions";
    for url in [
        "https://example.org/v1/chat/completions/",
        "https://example.org/v1/chat/completions?extra",
        "https://example.org.evil.test/v1/chat/completions",
    ] {
        assert_eq!(
            api_key(url, |name| {
                assert_eq!(name, "SPEECH_HTTP_ENDPOINT");
                Some(trusted.to_owned())
            }),
            None
        );
    }
    assert_eq!(api_key(trusted, |_| None), None);
    assert_eq!(
        api_key(trusted, |name| match name {
            "SPEECH_HTTP_ENDPOINT" => Some(trusted.to_owned()),
            "SPEECH_HTTP_API_KEY" => Some("fixture".into()),
            _ => unreachable!(),
        })
        .as_deref(),
        Some("fixture")
    );
}

#[test]
fn echo_is_default_and_fixed_is_explicit() {
    let mut scheduler = Scheduler::new(1, 0, 1).unwrap();
    let ticket = scheduler
        .submit(SessionId(1), Policy::Queue)
        .unwrap()
        .ticket;
    let mut action = options();
    action.as_object_mut().unwrap().remove("responder");
    let mut fixed = options();
    fixed["responder"] = json!("fixed");
    for (settings, expected) in [(action, "聽到了嗎？"), (fixed, "fixed sample")] {
        let mut text = String::new();
        responder(settings)
            .stream(&ticket, "聽到了嗎？", &mut |delta| {
                text.push_str(delta);
                Ok(())
            })
            .unwrap();
        assert_eq!(text, expected);
    }
    scheduler.release(ticket.id()).unwrap();
}

fn response(id: u64) -> Action {
    Action::Respond {
        turn: TurnId(id),
        endpoint: Endpoint::Silence,
    }
}

#[test]
fn revisions_and_interrupted_replies_keep_separate_ids_and_latencies() {
    let mut snapshot = Snapshot::default();
    assert_eq!(json!(snapshot)["phase"], "preparing");
    snapshot.levels(0.1, 0.);
    snapshot.decision(Action::Wait, None, "abc");
    let draft = json!(snapshot)["messages"][0].clone();
    assert_eq!(draft["state"], "partial");
    let first = RequestId::new(1, 1);
    snapshot.decision(response(1), Some(first), "abcd");
    snapshot.update(LiveEvent::Delta {
        request: first,
        text: "go",
    });
    snapshot.update(LiveEvent::Delta {
        request: first,
        text: " on",
    });
    snapshot.decision(Action::Pause, Some(first), "嗯");
    snapshot.update(LiveEvent::FirstPcm {
        request: first,
        elapsed: Duration::from_millis(42),
    });
    assert_eq!(json!(snapshot)["phase"], "paused");
    snapshot.decision(Action::Backchannel, Some(first), "嗯");
    assert_eq!(json!(snapshot)["phase"], "speaking");
    assert_eq!(json!(snapshot)["first_pcm_ms"], 42);
    snapshot.decision(Action::Pause, Some(first), "wa");
    snapshot.decision(Action::Interrupt, Some(first), "wait");
    let second = RequestId::new(1, 2);
    snapshot.decision(response(2), Some(second), "wait!");
    snapshot.update(LiveEvent::Delta {
        request: first,
        text: "stale",
    });
    snapshot.update(LiveEvent::FirstPcm {
        request: first,
        elapsed: Duration::from_millis(80),
    });
    let view = json!(snapshot);
    assert_eq!(view["phase"], "thinking");
    assert_eq!(view["turns"], 2);
    assert_eq!(view["interruptions"], 1);
    assert!(view["first_pcm_ms"].is_null());
    assert_eq!(
        view["messages"][0],
        json!({"id":draft["id"], "role":"user", "state":"final", "text":"abcd"})
    );
    assert_eq!(view["messages"][1]["text"], "go on");
    assert_eq!(view["messages"][1]["state"], "interrupted");
    assert_eq!(view["messages"][2]["text"], "wait!");
    assert!(!view.to_string().contains("stale"));
    snapshot.update(LiveEvent::Delta {
        request: second,
        text: "okay",
    });
    snapshot.update(LiveEvent::FirstPcm {
        request: second,
        elapsed: Duration::from_millis(20),
    });
    let report = AudioReport {
        device_id: "private".into(),
        sample_rate: 24000,
        channels: 1,
        sample_format: "f32".into(),
        wav_sample_rate: 24000,
        wav_frames: 240,
        playback_time_estimated: true,
        stats: StreamStats::default(),
    };
    snapshot.update(LiveEvent::Playback {
        request: second,
        report: &report,
    });
    let view = json!(snapshot);
    assert_eq!(view["phase"], "listening");
    assert_eq!(view["first_pcm_ms"], 20);
    assert_eq!(view["messages"][3]["state"], "final");
    assert!(!view.to_string().contains("private"));
}

#[test]
fn long_sessions_keep_bounded_utf8_snapshots_and_meter_both_signals() {
    let mut snapshot = Snapshot::default();
    for _ in 0..100 {
        for input in [0.1, 0.75, 0.2, 0.3] {
            snapshot.update(LiveEvent::Levels { input, output: 0.5 });
        }
    }
    assert_eq!(snapshot.elapsed_ms, 4000);
    assert_eq!(snapshot.input_levels, vec![0.75; MAX_LEVELS]);
    assert_eq!(snapshot.output_levels, vec![0.5; MAX_LEVELS]);
    let text = "语音".repeat(2000);
    for turn in 1..=50 {
        let request = RequestId::new(1, turn);
        snapshot.decision(response(turn), Some(request), &text);
        for _ in 0..3 {
            snapshot.update(LiveEvent::Delta {
                request,
                text: &text,
            });
        }
    }
    assert_eq!(snapshot.messages.len(), MAX_MESSAGES);
    assert!(
        snapshot
            .messages
            .iter()
            .all(|m| m.text.len() <= MAX_MESSAGE_BYTES && m.text.ends_with('…'))
    );
    assert_eq!(snapshot.messages.back().unwrap().id, 100);
}

#[test]
fn poll_returns_the_latest_snapshot_until_stop_and_cancel_discards_it() {
    let mut host = Host::default();
    for id in [9, 10] {
        let (sent, ready) = sync_channel(1);
        host.start(id, move |control| {
            control.progress.lock().unwrap().realtime = Some(Snapshot::default());
            publish(
                control,
                LiveEvent::Levels {
                    input: 0.8,
                    output: 0.2,
                },
            )
            .unwrap();
            publish(
                control,
                LiveEvent::Decision {
                    observation: Observation {
                        voiced: true,
                        at_ms: 0,
                        evidence: Evidence::Words,
                        eou: false,
                        replying: false,
                    },
                    action: Action::Wait,
                    request: None,
                    submitted_source_frames: None,
                    text: "private",
                },
            )
            .unwrap();
            sent.send(()).unwrap();
            while !control.stopping() && !control.disconnected() {
                std::thread::park_timeout(Duration::from_millis(1));
            }
            publish(
                control,
                LiveEvent::Levels {
                    input: 0.,
                    output: 0.,
                },
            )
            .unwrap();
            Ok(Output::Stopped)
        })
        .unwrap();
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let first = host.poll(id).unwrap();
        assert_eq!(first["realtime"]["messages"][0]["text"], "private");
        assert_eq!(first["realtime"], host.poll(id).unwrap()["realtime"]);
        assert_eq!(first["jsonl"], "");
        if id == 9 {
            request(&mut host, json!({"type":"stop", "job":id}));
            wait_for_worker(&host);
            assert_eq!(host.poll(id).unwrap()["stopped"], true);
        } else {
            host.job(id)
                .unwrap()
                .control
                .progress
                .lock()
                .unwrap()
                .polled -= Duration::from_secs(11);
            wait_for_worker(&host);
            assert_eq!(host.poll(id), Err("stale"));
            assert!(
                host.job(id)
                    .unwrap()
                    .control
                    .progress
                    .lock()
                    .unwrap()
                    .realtime
                    .is_none()
            );
        }
    }
}
