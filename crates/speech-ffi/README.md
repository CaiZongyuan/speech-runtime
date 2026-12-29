# Experimental host PCM C probe

This M0 probe wraps `speech_runtime::HostAudioStream` for one capture or render
reference stream per handle. It checks borrowed PCM layout, timing and lifecycle
using synthetic inputs. Device I/O, speech inference and the M1 session and
cancellation ABI are outside this probe. [C contract](include/speech_pcm.h)

The host serializes calls, supplies valid buffers and stops callbacks before
release. Only creation allocates a handle. Frame validation and rejection run
in constant time without allocating or retaining samples. Unwinding Rust panics
return `SPEECH_PCM_V1_PANIC`. Release the handle after that error. The guard
leaks the panic payload to avoid a second panic in its destructor. Aborting
panics and allocator aborts terminate the process.

## Windows C smoke test

Use an x64 MSVC Developer PowerShell at the workspace root with Rust 1.98 and
[huacnlee Cargo activated](../../docs/PLAN.md#local-development). The C11 caller
prints a status trace and exits nonzero on the first mismatch.

```powershell
cargo build -p speech-ffi
cl.exe /nologo /std:c11 /W4 /WX /MD /Icrates\speech-ffi\include crates\speech-ffi\tests\smoke.c /Fotarget\debug\speech_pcm_smoke.obj /Fetarget\debug\speech_pcm_smoke.exe /link target\debug\speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
.\target\debug\speech_pcm_smoke.exe
```

## Mobile compile checks

With the corresponding Rust targets installed, build both library forms.

```powershell
cargo build -p speech-ffi --target aarch64-linux-android
cargo build -p speech-ffi --target aarch64-apple-ios
cargo build -p speech-ffi --target aarch64-apple-ios-sim
```

The C smoke test passed on Windows x64 with MSVC. All three ARM64 static
archives built there and an Android NDK C consumer linked successfully.
Apple SDK linking, mobile execution and real audio hardware still require
platform tests. [Mobile verification](../../docs/MOBILE.md#mobile-library-checks)
