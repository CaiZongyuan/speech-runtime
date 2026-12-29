//! Worker-side WebRTC Audio Processing via the Sonora Rust port.
use crate::{AudioError, wav::TEN_MS};

/// Whether this desktop build includes the software AEC3 processor.
pub const APM_AVAILABLE: bool = cfg!(feature = "apm");

/// One adaptive filter per duplex session. The host supplies paired render
/// and capture blocks on a common 16 kHz timeline, after output gain/muting.
pub struct EchoCanceller {
    #[cfg(feature = "apm")]
    processor: sonora::AudioProcessing,
    next_frame: Option<u64>,
}

impl EchoCanceller {
    /// Returns [AudioError::ApmUnavailable] in a native build without APM.
    pub fn new() -> Result<Self, AudioError> {
        #[cfg(feature = "apm")]
        return Ok(Self {
            processor: processor(),
            next_frame: None,
        });
        #[cfg(not(feature = "apm"))]
        Err(AudioError::ApmUnavailable)
    }

    /// Forget filter history on route changes, including changes that
    /// preserve the sample clock. Frame gaps reset the filter automatically.
    pub fn reset(&mut self) {
        #[cfg(feature = "apm")]
        {
            self.processor = processor();
        }
        self.next_frame = None;
    }

    /// Process one paired 10 ms step. Supply the actual render signal,
    /// including silence, and the combined output and input delay in ms.
    /// The result is mono, echo-cancelled capture. Call on a DSP worker.
    pub fn process(
        &mut self,
        first_frame: u64,
        delay_ms: u16,
        render: &[f32],
        capture: &[f32],
    ) -> Result<[f32; TEN_MS], AudioError> {
        if render.len() != TEN_MS || capture.len() != TEN_MS {
            return Err(AudioError::InvalidPcm("APM requires two 160-frame blocks"));
        }
        if delay_ms > 500 {
            return Err(AudioError::InvalidPcm("APM delay exceeds 500 ms"));
        }
        if !render
            .iter()
            .chain(capture)
            .all(|s| (-1.0..=1.0).contains(s))
        {
            return Err(AudioError::InvalidPcm("APM expects normalized finite PCM"));
        }
        let next = first_frame
            .checked_add(TEN_MS as u64)
            .ok_or(AudioError::InvalidPcm("APM frame offset overflow"))?;
        if self.next_frame.is_some_and(|frame| frame != first_frame) {
            self.reset();
        }
        let output = self.process_pair(delay_ms, render, capture)?;
        self.next_frame = Some(next);
        Ok(output)
    }

    #[cfg(feature = "apm")]
    fn process_pair(
        &mut self,
        delay_ms: u16,
        render: &[f32],
        capture: &[f32],
    ) -> Result<[f32; TEN_MS], AudioError> {
        let mut output = [0.0; TEN_MS];
        let failed = |err: sonora::Error| AudioError::Apm(err.to_string());
        self.processor
            .process_render_f32(&[render], &mut [&mut output])
            .map_err(failed)?;
        self.processor
            .set_stream_delay_ms(i32::from(delay_ms))
            .map_err(failed)?;
        self.processor
            .process_capture_f32(&[capture], &mut [&mut output])
            .map_err(failed)?;
        Ok(output)
    }

    #[cfg(not(feature = "apm"))]
    fn process_pair(&mut self, _: u16, _: &[f32], _: &[f32]) -> Result<[f32; TEN_MS], AudioError> {
        Err(AudioError::ApmUnavailable)
    }
}

#[cfg(feature = "apm")]
fn processor() -> sonora::AudioProcessing {
    let mono = sonora::StreamConfig::new(crate::wav::RATE, 1);
    sonora::AudioProcessing::builder()
        .config(sonora::Config {
            echo_canceller: Some(sonora::config::EchoCanceller::default()),
            ..Default::default()
        })
        .render_config(mono)
        .capture_config(mono)
        .build()
}
