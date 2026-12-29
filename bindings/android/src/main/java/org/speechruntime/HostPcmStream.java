package org.speechruntime;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Objects;

/** One PCM direction. Use on a worker and close after the producer stops. */
public final class HostPcmStream implements AutoCloseable {
    static { System.loadLibrary("speech_pcm_jni"); }
    private static final int PANIC = 13;

    public enum Format { I16, F32 }

    public enum Suspension {
        INTERRUPTION(1), ROUTE_CHANGED(2), BACKGROUND(3);
        private final int code;
        Suspension(int code) { this.code = code; }
    }

    public enum Fault {
        PERMISSION_DENIED(4), DEVICE_LOST(5), DEVICE_FAILURE(6);
        private final int code;
        Fault(int code) { this.code = code; }
    }

    /** The status is the original speech_pcm_v1_status from speech_pcm.h. */
    public static final class PcmException extends IllegalStateException {
        private static final long serialVersionUID = 1L;
        public final int status;

        private PcmException(int status) {
            super("speech_pcm_v1 returned " + status);
            this.status = status;
        }
    }

    private long handle;

    public HostPcmStream(long clock) {
        long[] slot = new long[1];
        check(nativeCreate(clock, slot));
        handle = slot[0];
    }

    private long stream() {
        if (handle == 0) throw new IllegalStateException("PCM stream is closed");
        return handle;
    }

    private void check(int status) {
        if (status == 0) return;
        if (status == PANIC && handle != 0) close();
        throw new PcmException(status);
    }

    /** Borrows position..limit without advancing it. The producer must keep those
     * bytes immutable until return. A rejection accepts zero frames. */
    public synchronized void accept(ByteBuffer samples, Format format, long clock, long firstFrame,
                                    long timestampNs, int sampleRate, int channels, boolean discontinuity) {
        Objects.requireNonNull(format);
        if (!samples.isDirect() || samples.order() != ByteOrder.nativeOrder()) {
            throw new IllegalArgumentException("Expected a native-order direct ByteBuffer");
        }
        check(nativeAccept(stream(), samples, samples.position(), samples.remaining(),
                format == Format.F32, clock, firstFrame, timestampNs, sampleRate, channels, discontinuity));
    }

    public synchronized void suspend(Suspension reason) {
        check(nativeSuspend(stream(), reason.code));
    }

    public synchronized void fault(Fault cause) {
        check(nativeFault(stream(), cause.code));
    }

    public synchronized void reset() {
        check(nativeReset(stream()));
    }

    public synchronized void resume(long clock) {
        check(nativeResume(stream(), clock));
    }

    @Override public synchronized void close() {
        if (handle != 0) {
            long owned = handle;
            handle = 0;
            check(nativeRelease(owned));
        }
    }

    private static native int nativeCreate(long clock, long[] slot);
    private static native int nativeAccept(long handle, ByteBuffer samples, int offset, int bytes,
            boolean floatingPoint, long clock, long firstFrame, long timestampNs, int sampleRate,
            int channels, boolean discontinuity);
    private static native int nativeSuspend(long handle, int reason);
    private static native int nativeFault(long handle, int cause);
    private static native int nativeReset(long handle);
    private static native int nativeResume(long handle, long clock);
    private static native int nativeRelease(long handle);
}
