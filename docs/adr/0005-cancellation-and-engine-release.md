# Confirm cancellation at the output queue

An engine may still be computing after playback stops, or it may return while the host holds queued PCM. Invalidate the generation immediately and publish `Cancelled` once the final output owner confirms the cutoff. Callers that need to reclaim resources can wait independently for the engine call and callbacks to finish.

[Cancellation contract](../CORE.md#cancellation-and-release) · [NeuTTS cooperative stop](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h#L146-L170) · [WASAPI output submission](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/src/host/wasapi/stream.rs#L992-L1015)
