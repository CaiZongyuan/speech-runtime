#include "org_speechruntime_HostPcmStream.h" /* javac -h */
#include "speech_pcm.h"

static speech_pcm_v1_stream *stream(jlong handle) {
    return (speech_pcm_v1_stream *)(intptr_t)handle;
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeCreate(
        JNIEnv *env, jclass type, jlong clock, jlongArray slot) {
    (void)type;
    if (clock < 0 || !slot || (*env)->GetArrayLength(env, slot) != 1) {
        return SPEECH_PCM_V1_INVALID_ARGUMENT;
    }
    speech_pcm_v1_stream *owned = NULL;
    int32_t status = speech_pcm_v1_create(SPEECH_PCM_V1_VERSION, (uint64_t)clock, &owned);
    if (status != SPEECH_PCM_V1_OK) return status;
    jlong value = (jlong)(intptr_t)owned;
    (*env)->SetLongArrayRegion(env, slot, 0, 1, &value);
    if ((*env)->ExceptionCheck(env)) {
        speech_pcm_v1_release(&owned);
        return SPEECH_PCM_V1_INVALID_ARGUMENT;
    }
    return SPEECH_PCM_V1_OK;
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeAccept(
        JNIEnv *env, jclass type, jlong handle, jobject buffer, jint offset, jint bytes,
        jboolean floating_point, jlong clock, jlong first_frame, jlong timestamp_ns,
        jint sample_rate, jint channels, jboolean discontinuity) {
    (void)type;
    if (!buffer || offset < 0 || bytes < 0 || clock < 0 || first_frame < 0 || timestamp_ns < 0 ||
        sample_rate <= 0 || channels <= 0 || channels > UINT16_MAX) {
        return SPEECH_PCM_V1_INVALID_ARGUMENT;
    }
    jlong capacity = (*env)->GetDirectBufferCapacity(env, buffer);
    if ((jlong)offset + bytes > capacity) return SPEECH_PCM_V1_INVALID_ARGUMENT;
    size_t width = floating_point ? sizeof(float) : sizeof(int16_t);
    if (bytes == 0 || (size_t)bytes % width != 0) return SPEECH_PCM_V1_INVALID_FRAME;
    const uint8_t *base = (*env)->GetDirectBufferAddress(env, buffer);
    if (!base || (uintptr_t)(base + offset) % width != 0) return SPEECH_PCM_V1_INVALID_ARGUMENT;
    speech_pcm_v1_frame frame = {
        (uint64_t)clock, (uint64_t)first_frame, (uint64_t)timestamp_ns,
        (uint32_t)sample_rate, (uint16_t)channels, discontinuity
    };
    const void *samples = base + offset;
    size_t count = (size_t)bytes / width;
    if (floating_point) return speech_pcm_v1_accept_f32(stream(handle), frame, samples, count);
    return speech_pcm_v1_accept_i16(stream(handle), frame, samples, count);
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeSuspend(
        JNIEnv *env, jclass type, jlong handle, jint reason) {
    (void)env;
    (void)type;
    return speech_pcm_v1_suspend(stream(handle), (uint32_t)reason);
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeFault(
        JNIEnv *env, jclass type, jlong handle, jint cause) {
    (void)env;
    (void)type;
    return speech_pcm_v1_fault(stream(handle), (uint32_t)cause);
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeReset(
        JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    return speech_pcm_v1_reset(stream(handle));
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeResume(
        JNIEnv *env, jclass type, jlong handle, jlong clock) {
    (void)env;
    (void)type;
    if (clock < 0) return SPEECH_PCM_V1_INVALID_ARGUMENT;
    return speech_pcm_v1_resume(stream(handle), (uint64_t)clock);
}

JNIEXPORT jint JNICALL Java_org_speechruntime_HostPcmStream_nativeRelease(
        JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    speech_pcm_v1_stream *owned = stream(handle);
    return speech_pcm_v1_release(&owned);
}
