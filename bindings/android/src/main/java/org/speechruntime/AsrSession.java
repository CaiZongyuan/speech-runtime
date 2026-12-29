package org.speechruntime;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Objects;
import java.util.function.Consumer;

/** Synchronous recognition. Open, use and close on one dedicated worker thread. */
public final class AsrSession implements AutoCloseable {
    static { System.loadLibrary("speech_pcm_jni"); }

    public enum Drain { EMPTY, DONE }

    /** Original speech_asr_v1_status codes from speech_asr.h. */
    public static final class AsrException extends IllegalStateException {
        private static final long serialVersionUID = 1L;
        public static final int VERSION_MISMATCH = 1;
        public static final int INVALID_ARGUMENT = 2;
        public static final int INVALID_FRAME = 3;
        public static final int FAULTED = 6;
        public static final int PANIC = 13;
        public static final int INVALID_STATE = 21;
        public static final int BACKPRESSURE = 23;
        public static final int WRONG_THREAD = 25;
        public static final int MODEL_ERROR = 26;
        public final int status;

        private AsrException(int status) {
            super("speech_asr_v1 returned " + status);
            this.status = status;
        }
    }

    private static final int EMPTY = 14;
    private static final int DONE = 15;
    private final Thread owner = Thread.currentThread();
    private long handle;

    private AsrSession() {}

    /** Load verified local assets from an absolute path for en, zh-Hans or zh-Hant (1..32 threads). */
    public static AsrSession open(String modelDir, String language, int threads) {
        AsrSession session = new AsrSession();
        long[] slot = new long[1];
        session.check(nativeCreate(utf8(modelDir), utf8(language), threads, slot));
        session.handle = slot[0];
        return session;
    }

    private static byte[] utf8(String value) {
        if (!StandardCharsets.UTF_8.newEncoder().canEncode(value)) {
            throw new IllegalArgumentException("Unpaired surrogate in ASR configuration");
        }
        return value.getBytes(StandardCharsets.UTF_8);
    }

    private void requireOwner() {
        if (Thread.currentThread() != owner) throw new AsrException(AsrException.WRONG_THREAD);
    }

    private long stream() {
        requireOwner();
        if (handle == 0) throw new IllegalStateException("ASR session is closed");
        return handle;
    }

    private void check(int status) {
        if (status == 0) return;
        if (status == AsrException.FAULTED || status == AsrException.PANIC) close();
        throw new AsrException(status);
    }

    /** Borrow position..limit as contiguous mono 16 kHz floats in [-1, 1]. Keep the
     * bytes immutable until return. Drain and retry the same block on BACKPRESSURE. */
    public void push(ByteBuffer samples) {
        long owned = stream();
        if (!samples.isDirect() || samples.order() != ByteOrder.nativeOrder()) {
            throw new IllegalArgumentException("Expected a native-order direct ByteBuffer");
        }
        check(nativePush(owned, samples, samples.position(), samples.remaining()));
    }

    /** Deliver owned UTF-8 JSONL snapshots in order, including each trailing LF.
     * EMPTY needs input. DONE follows the terminal event. If the consumer throws,
     * its line has been consumed and the remaining events can still be drained. */
    public Drain drain(Consumer<String> consumer) {
        Objects.requireNonNull(consumer);
        byte[][] line = new byte[1][];
        while (true) {
            int status = nativeNext(stream(), line);
            if (status == EMPTY) return Drain.EMPTY;
            if (status == DONE) return Drain.DONE;
            check(status);
            consumer.accept(new String(line[0], StandardCharsets.UTF_8));
        }
    }

    /** Flush once through final after draining the last push. Drain again through DONE. */
    public void finish() {
        check(nativeFinish(stream()));
    }

    /** Drop the decoder between calls. Drain pending observations followed by cancelled. */
    public void cancel() {
        check(nativeCancel(stream()));
    }

    /** Release on the opening thread, abandoning any unfinished work. */
    @Override public void close() {
        requireOwner();
        if (handle == 0) return;
        int status = nativeRelease(handle);
        if (status != AsrException.WRONG_THREAD) handle = 0;
        if (status != 0) throw new AsrException(status);
    }

    private static native int nativeCreate(byte[] modelDir, byte[] language, int threads, long[] slot);
    private static native int nativePush(long handle, ByteBuffer samples, int offset, int bytes);
    private static native int nativeNext(long handle, byte[][] line);
    private static native int nativeFinish(long handle);
    private static native int nativeCancel(long handle);
    private static native int nativeRelease(long handle);
}
