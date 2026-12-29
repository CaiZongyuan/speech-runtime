#![cfg(all(
    feature = "neutts",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

use libloading::Library;
use speech_core::{RequestId, SegmentId};
use speech_tts::{NEUTTS_VERSION, NeuTts, NeuTtsConfig, TtsEngine, TtsError, TtsEvent, TtsRequest};
use std::cell::Cell;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

struct MockDir(PathBuf);

impl Drop for MockDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn build_mock() -> (MockDir, PathBuf) {
    let dir = env::temp_dir().join(format!("speech-tts-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = MockDir(dir);
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/mock.c");
    let file = format!("mock{}", env::consts::DLL_SUFFIX);
    #[cfg(target_env = "msvc")]
    let mut compiler = {
        let mut cl = find_msvc_tools::find(env::consts::ARCH, "cl.exe").unwrap();
        cl.args(["/nologo", "/LD", "/std:c11", "/W4", "/WX"])
            .arg(format!("/Fe:{file}"));
        cl
    };
    #[cfg(not(target_env = "msvc"))]
    let mut compiler = {
        let mut cc = process::Command::new("cc");
        cc.args([
            "-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC", "-shared", "-o", &file,
        ]);
        cc
    };
    let status = compiler.current_dir(&dir.0).arg(source).status().unwrap();
    assert!(status.success());
    let path = dir.0.join(file);
    (dir, path)
}

#[test]
fn loads_a_c_peer_and_obeys_callback_and_release_contracts() {
    let (_dir, library) = build_mock();
    let mut config = NeuTtsConfig {
        library,
        backbone: "backbone".into(),
        decoder: "decoder".into(),
        data_dir: "data".into(),
        voice: "voice".into(),
        transcript: "fail".into(),
        voice_language: "en".into(),
        threads: 3,
    };
    // SAFETY: we built this private library above. Additional counters are
    // exported by mock.c and the Library guard outlives every call to them.
    let peer = unsafe { Library::new(&config.library) }.unwrap();
    // SAFETY: these three symbols and signatures are defined in mock.c.
    let (live, stops, wrong_version) = unsafe {
        (
            peer.get::<unsafe extern "C" fn() -> i32>(b"mock_live")
                .unwrap(),
            peer.get::<unsafe extern "C" fn() -> i32>(b"mock_stops")
                .unwrap(),
            peer.get::<unsafe extern "C" fn(i32)>(b"mock_wrong_version")
                .unwrap(),
        )
    };
    // SAFETY: all calls below target only the compiled fixture.
    let mut engine = unsafe {
        wrong_version(1);
        assert_eq!(NeuTts::probe(&config.library), Err(TtsError::AbiMismatch));
        wrong_version(0);
        assert_eq!(NeuTts::probe(&config.library).unwrap(), NEUTTS_VERSION);
        assert!(matches!(
            NeuTts::open(&config),
            Err(TtsError::Native { status: 4, .. })
        ));
        assert_eq!(live(), 0);
        config.transcript = "mismatch".into();
        assert!(matches!(
            NeuTts::open(&config),
            Err(TtsError::VoiceMismatch)
        ));
        assert_eq!(live(), 0);
        config.transcript = "ok".into();
        NeuTts::open(&config).unwrap()
    };
    assert!(engine.supports_language("zh").unwrap());
    assert_eq!(engine.normalise("ok", "zh").unwrap(), "x");
    assert!(matches!(
        engine.normalise("invalid", "en"),
        Err(TtsError::InvalidOutput(_))
    ));
    assert_eq!(
        engine.normalise("ok", "xx"),
        Err(TtsError::UnsupportedLanguage)
    );

    let request = TtsRequest {
        request: RequestId::new(3, 5),
        segment: SegmentId(2),
        text: "ok",
        language: "zh",
        seed: u64::MAX,
    };
    let mut events = Vec::new();
    engine
        .synthesize(request, &|| false, &mut |event| {
            events.push(event);
            Ok(())
        })
        .unwrap();
    let [
        TtsEvent::Word(word),
        TtsEvent::Pcm(first),
        TtsEvent::Pcm(second),
    ] = events.as_slice()
    else {
        panic!("unexpected callback order");
    };
    assert_eq!(word.text, "first");
    assert_eq!((word.index, word.start_s, word.end_s), (0, 0.0, 0.0001));
    assert_eq!(word.request, request.request);
    assert_eq!(first.segment, request.segment);
    assert_eq!(first.first_frame, 0);
    assert_eq!(first.samples, [0.25, -0.25]);
    assert_eq!(second.first_frame, 2);
    assert_eq!(second.samples, [0.5]);

    let mut count = 0;
    assert_eq!(
        engine.synthesize(request, &|| false, &mut |_| {
            count += 1;
            Err(TtsError::Backpressure)
        }),
        Err(TtsError::Backpressure)
    );
    assert_eq!(count, 1);
    let cancelled = Cell::new(false);
    assert_eq!(
        engine.synthesize(request, &|| cancelled.get(), &mut |event| {
            assert!(!cancelled.get());
            cancelled.set(matches!(event, TtsEvent::Pcm(_)));
            Ok(())
        }),
        Err(TtsError::Cancelled)
    );
    assert_eq!(
        engine.synthesize(request, &|| true, &mut |_| panic!("pre-cancelled")),
        Err(TtsError::Cancelled)
    );
    assert_eq!(
        engine.synthesize(request, &|| false, &mut |_| panic!("consumer panicked")),
        Err(TtsError::CallbackPanicked)
    );
    // SAFETY: mock_stops is live until peer is dropped.
    assert_eq!(unsafe { stops() }, 3);

    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("panic payload destructor");
        }
    }
    assert_eq!(
        engine.synthesize(request, &|| false, &mut |_| std::panic::panic_any(
            PanicOnDrop
        )),
        Err(TtsError::CallbackPanicked)
    );

    let mut run =
        |text| engine.synthesize(TtsRequest { text, ..request }, &|| false, &mut |_| Ok(()));
    assert_eq!(run("short"), Err(TtsError::Truncated));
    assert!(matches!(run("bad\0input"), Err(TtsError::InvalidInput(_))));
    for text in ["bad-word", "bad-time", "bad-pcm", "missing"] {
        assert!(matches!(run(text), Err(TtsError::InvalidOutput(_))));
    }
    run("ok").unwrap();
    drop(engine);
    // SAFETY: peer still owns the library with mock_live's static counters.
    assert_eq!(unsafe { live() }, 0);
}
