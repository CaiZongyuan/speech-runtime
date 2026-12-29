#include "org_speechruntime_AsrSession.h" /* javac -h */
#include "speech_asr.h"

static speech_asr_v1 *stream(jlong handle) {
    return (speech_asr_v1 *)(intptr_t)handle;
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativeCreate(
        JNIEnv *env, jclass type, jbyteArray dir, jbyteArray language, jint threads, jlongArray slot) {
    (void)type;
    if (speech_asr_v1_version() != SPEECH_ASR_V1_VERSION) return SPEECH_ASR_V1_VERSION_MISMATCH;
    if (!dir || !language || !slot || (*env)->GetArrayLength(env, slot) != 1) {
        return SPEECH_ASR_V1_INVALID_ARGUMENT;
    }
    jsize dir_len = (*env)->GetArrayLength(env, dir);
    jsize lang_len = (*env)->GetArrayLength(env, language);
    if (!dir_len || !lang_len) return SPEECH_ASR_V1_INVALID_ARGUMENT;

    /* The C interface takes standard UTF-8. JNI string functions use modified UTF-8. */
    jbyte *path = (*env)->GetByteArrayElements(env, dir, NULL);
    if (!path) return SPEECH_ASR_V1_INVALID_ARGUMENT;
    jbyte *lang = (*env)->GetByteArrayElements(env, language, NULL);
    if (!lang) {
        (*env)->ReleaseByteArrayElements(env, dir, path, JNI_ABORT);
        return SPEECH_ASR_V1_INVALID_ARGUMENT;
    }
    speech_asr_v1 *owned = NULL;
    speech_asr_v1_status status = speech_asr_v1_create(SPEECH_ASR_V1_VERSION,
            (const char *)path, (size_t)dir_len, (const char *)lang, (size_t)lang_len,
            (uint32_t)threads, &owned);
    (*env)->ReleaseByteArrayElements(env, language, lang, JNI_ABORT);
    (*env)->ReleaseByteArrayElements(env, dir, path, JNI_ABORT);
    if (status != SPEECH_ASR_V1_OK) return status;

    jlong handle = (jlong)(intptr_t)owned;
    (*env)->SetLongArrayRegion(env, slot, 0, 1, &handle);
    if ((*env)->ExceptionCheck(env)) {
        speech_asr_v1_release(&owned);
        return SPEECH_ASR_V1_INVALID_ARGUMENT;
    }
    return SPEECH_ASR_V1_OK;
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativePush(
        JNIEnv *env, jclass type, jlong handle, jobject buffer, jint offset, jint bytes) {
    (void)type;
    if (!buffer || offset < 0 || bytes <= 0 ||
        (jlong)offset + bytes > (*env)->GetDirectBufferCapacity(env, buffer)) {
        return SPEECH_ASR_V1_INVALID_ARGUMENT;
    }
    if ((size_t)bytes % sizeof(float) != 0) return SPEECH_ASR_V1_INVALID_FRAME;
    const uint8_t *base = (*env)->GetDirectBufferAddress(env, buffer);
    if (!base || (uintptr_t)(base + offset) % _Alignof(float) != 0) {
        return SPEECH_ASR_V1_INVALID_ARGUMENT;
    }
    return speech_asr_v1_push_f32(stream(handle), (const float *)(base + offset),
            (size_t)bytes / sizeof(float));
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativeNext(
        JNIEnv *env, jclass type, jlong handle, jobjectArray out) {
    (void)type;
    if (!out || (*env)->GetArrayLength(env, out) != 1) return SPEECH_ASR_V1_INVALID_ARGUMENT;
    speech_asr_v1_jsonl line;
    speech_asr_v1_status status = speech_asr_v1_next_jsonl(stream(handle), &line);
    if (status != SPEECH_ASR_V1_OK) return status;

    /* Copy the borrowed line before another call can invalidate it. */
    if (line.len > INT32_MAX) return SPEECH_ASR_V1_FAULTED;
    jbyteArray bytes = (*env)->NewByteArray(env, (jsize)line.len);
    if (!bytes) return SPEECH_ASR_V1_FAULTED;
    (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)line.len, (const jbyte *)line.data);
    if ((*env)->ExceptionCheck(env)) return SPEECH_ASR_V1_FAULTED;
    (*env)->SetObjectArrayElement(env, out, 0, bytes);
    return SPEECH_ASR_V1_OK;
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativeFinish(
        JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    return speech_asr_v1_finish(stream(handle));
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativeCancel(
        JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    return speech_asr_v1_cancel(stream(handle));
}

JNIEXPORT jint JNICALL Java_org_speechruntime_AsrSession_nativeRelease(
        JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    speech_asr_v1 *owned = stream(handle);
    return speech_asr_v1_release(&owned);
}
