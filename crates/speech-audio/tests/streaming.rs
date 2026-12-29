#![cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]

use std::time::Duration;

use hound::{SampleFormat, WavSpec, WavWriter};
use speech_audio::{APM_AVAILABLE, AudioError, EchoCanceller, visit_mic_16k, visit_wav_16k};

#[test]
fn wav_visitor_converts_stereo_and_keeps_exact_fractional_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stereo.wav");
    let mut writer = WavWriter::create(
        &path,
        WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 24,
            sample_format: SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..4411 {
        writer.write_sample(4_194_304_i32).unwrap();
        writer.write_sample(-2_097_152_i32).unwrap();
    }
    writer.finalize().unwrap();
    let mut lengths = Vec::new();
    let worker = std::thread::current().id();
    let total = visit_wav_16k(&path, |block| {
        assert_eq!(worker, std::thread::current().id());
        if block.len() == 160 {
            assert!((block[80] - 0.125).abs() < 0.001);
        }
        lengths.push(block.len());
        Ok(())
    })
    .unwrap();
    assert_eq!(total, 1601);
    assert_eq!(
        lengths,
        [160, 160, 160, 160, 160, 160, 160, 160, 160, 160, 1]
    );

    let mut calls = 0;
    let result = visit_wav_16k(path, |_| {
        calls += 1;
        Err(AudioError::Visitor("stop".to_owned()))
    });
    assert!(matches!(result, Err(AudioError::Visitor(message)) if message == "stop"));
    assert_eq!(calls, 1);
    assert!(matches!(
        visit_mic_16k(Duration::ZERO, None, |_| Ok(())),
        Err(AudioError::InvalidDuration)
    ));
}

#[cfg(not(feature = "apm"))]
#[test]
fn disabled_apm_reports_missing_capability() {
    assert_eq!(APM_AVAILABLE, cfg!(feature = "apm"));
    assert!(matches!(
        EchoCanceller::new(),
        Err(AudioError::ApmUnavailable)
    ));
}

#[cfg(feature = "apm")]
#[test]
fn wav_loopback_attenuates_delayed_echo_and_resets_on_gaps() {
    assert_eq!(APM_AVAILABLE, cfg!(feature = "apm"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("render.wav");
    let mut writer = WavWriter::create(
        &path,
        WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        },
    )
    .unwrap();
    let mut seed = 42_u32;
    for _ in 0..(160 * 400) {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        writer.write_sample(((seed >> 16) as i16) / 3).unwrap();
    }
    writer.finalize().unwrap();

    let mut apm = EchoCanceller::new().unwrap();
    let mut history = [[0.0; 160]; 4];
    let mut raw = 0.0;
    let mut clean = 0.0;
    let mut step = 0;
    visit_wav_16k(path, |render| {
        let capture = history[step % 4].map(|sample| sample * 0.5);
        history[step % 4].copy_from_slice(render);
        let output = apm.process(step as u64 * 160, 40, render, &capture)?;
        if step >= 300 {
            raw += capture.iter().map(|x| x * x).sum::<f32>();
            clean += output.iter().map(|x| x * x).sum::<f32>();
        }
        step += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(step, 400);
    eprintln!(
        "synthetic 40 ms echo, last second energy ratio = {}",
        clean / raw
    );
    assert!(raw > 0.0 && clean < raw * 0.1);

    let silence = [0.0; 160];
    let near = history[0];
    for invalid in [
        apm.process(0, 0, &silence[..159], &near),
        apm.process(0, 0, &silence, &near[..159]),
        apm.process(0, 501, &silence, &near),
        apm.process(0, 0, &[f32::NAN; 160], &near),
        apm.process(u64::MAX, 0, &silence, &near),
    ] {
        assert!(matches!(invalid, Err(AudioError::InvalidPcm(_))));
    }
    let fresh = EchoCanceller::new()
        .unwrap()
        .process(0, 0, &silence, &near)
        .unwrap();
    assert!(fresh.iter().any(|x| x.abs() > 0.01));
    assert_eq!(apm.process(0, 0, &silence, &near).unwrap(), fresh);
    apm.reset();
    assert_eq!(apm.process(160, 0, &silence, &near).unwrap(), fresh);
}
