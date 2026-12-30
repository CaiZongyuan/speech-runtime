use super::*;

pub(super) fn wait_for_worker(host: &Host) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !host.active.as_ref().unwrap().worker.is_finished() {
        assert!(Instant::now() < deadline, "worker did not return");
        thread::yield_now();
    }
}

pub(super) fn request(host: &mut Host, action: Value) -> Value {
    let message = json!({"version":1, "id":7, "command":{"op":"native", "action":action}});
    serde_json::from_str(&host.reply(&message.to_string())).unwrap()
}

#[test]
fn draft_playback_rejects_mismatched_mili_parameters_before_opening_devices() {
    let mut host = Host::default();
    let mut action = json!({"type":"speak", "language":"en", "tts_engine":"mili", "mili_voice":"linxi",
        "text":"test", "terms":{"dictionary":""}});
    assert_eq!(request(&mut host, action.clone())["error"], "language");
    action["language"] = json!("zh");
    action["tts_engine"] = json!("neutts");
    assert_eq!(
        request(&mut host, action.clone())["error"],
        "invalid_request"
    );
    action["tts_engine"] = json!("mili");
    action["device"] = json!(42);
    assert_eq!(request(&mut host, action)["error"], "device");
    assert!(host.active.is_none());
}

#[test]
fn isolated_cleanup_and_validation_never_echo_configuration_errors() {
    let mut host = Host::default();
    let dictionary =
        json!({"entries":[{"preferred":"Rust","aliases":["rust"], "project":"sdk"}]}).to_string();
    for (project, expected) in [
        ("sdk", "不要把 Rust 改成 50 ms"),
        ("other", "不要把 rust 改成 50 ms"),
    ] {
        let result = request(
            &mut host,
            json!({
                "type":"clean", "terms":{"dictionary":dictionary,"project":project}, "text":"嗯，不要把 rust 改成 50 ms"
            }),
        );
        assert_eq!(result["result"]["text"], expected);
    }
    for action in [
        json!({"type":"capture", "language":"en", "clean":true, "terms":{"dictionary":""}, "library":"private"}),
        json!({"type":"speak", "language":"unknown", "terms":{"dictionary":""}, "text":"private"}),
        json!({"type":"clean", "terms":{"dictionary":"private"}, "text":"private"}),
    ] {
        let result = request(&mut host, action);
        assert!(result["error"].is_string());
        assert!(!result.to_string().contains("private"));
        assert!(host.active.is_none());
    }
}

#[test]
fn enumeration_uses_local_handles_and_rejects_the_wrong_direction() {
    let mut host = Host::default();
    host.start(4, |_| {
        Ok(Output::Devices(vec![DeviceInfo {
            id: "private-endpoint-id".into(),
            name: "USB".into(),
            input: true,
            output: false,
            default_input: true,
            default_output: false,
        }]))
    })
    .unwrap();
    wait_for_worker(&host);
    let result = request(&mut host, json!({"type":"poll", "job":4}));
    assert_eq!(
        result["result"]["devices"],
        json!([{"name":"USB","input":true,"output":false}])
    );
    assert!(!result.to_string().contains("private"));
    assert_eq!(
        host.device(Some(0), true).unwrap().as_deref(),
        Some("private-endpoint-id")
    );
    assert_eq!(host.device(Some(0), false), Err("device"));
    assert_eq!(host.device(Some(1), true), Err("device"));
    assert_eq!(host.device(None, true), Ok(None));
}

#[test]
fn stop_drains_once_and_shutdown_joins_the_next_generation() {
    let mut host = Host::default();
    host.start(3, |control| {
        while !control.stopping() {
            thread::park_timeout(Duration::from_millis(1));
        }
        assert!(!control.disconnected());
        Ok(Output::Finished)
    })
    .unwrap();
    assert_eq!(host.start(4, |_| unreachable!()), Err("busy"));
    for _ in 0..2 {
        assert_eq!(
            request(&mut host, json!({"type":"stop", "job":3}))["result"]["job"],
            3
        );
    }
    wait_for_worker(&host);
    let reply = host.poll(3).unwrap();
    assert_eq!(reply["done"], true);
    assert!(reply.get("fault").is_none());
    let returned = Arc::new(AtomicBool::new(false));
    let worker_returned = returned.clone();
    host.start(4, move |control| {
        while !control.disconnected() {
            thread::park_timeout(Duration::from_millis(1));
        }
        worker_returned.store(true, Ordering::Release);
        Ok(Output::Stopped)
    })
    .unwrap();
    assert_eq!(
        request(&mut host, json!({"type":"cancel", "job":3}))["error"],
        "stale"
    );
    assert!(!host.job(4).unwrap().control.stopping());
    host.shutdown();
    assert!(returned.load(Ordering::Acquire));
    assert!(host.active.is_none());
}

#[test]
fn lost_polling_invalidates_pending_output_and_allows_a_fresh_worker() {
    let mut host = Host::default();
    host.start(5, |control| {
        control.progress.lock().unwrap().jsonl = "private".into();
        Ok(Output::Finished)
    })
    .unwrap();
    wait_for_worker(&host);
    host.job(5).unwrap().control.progress.lock().unwrap().polled -= Duration::from_secs(11);
    assert_eq!(host.poll(5), Err("stale"));
    host.start(6, |_| Err("device")).unwrap();
    wait_for_worker(&host);
    assert_eq!(host.poll(6).unwrap()["fault"], "device");
}
