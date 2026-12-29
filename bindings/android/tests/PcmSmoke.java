import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import org.speechruntime.HostPcmStream;
import org.speechruntime.HostPcmStream.Format;

/** Synthetic JNI check, runnable with a desktop JDK and a host-architecture library. */
public final class PcmSmoke {
    private static void expect(int status, Runnable call) {
        try {
            call.run();
            throw new AssertionError("Expected status " + status);
        } catch (HostPcmStream.PcmException error) {
            if (error.status != status) throw error;
        }
    }

    public static void main(String[] args) {
        ByteBuffer i16 = ByteBuffer.allocateDirect(328).order(ByteOrder.nativeOrder());
        i16.position(4);
        i16.limit(324);
        ByteBuffer f32 = ByteBuffer.allocateDirect(1920).order(ByteOrder.nativeOrder());
        HostPcmStream stream = new HostPcmStream(1);
        try (HostPcmStream owned = stream) {
            owned.accept(i16, Format.I16, 1, 0, 0, 16000, 1, false);
            if (i16.position() != 4 || i16.limit() != 324) throw new AssertionError();
            i16.putShort(4, (short) 7);
            owned.accept(i16, Format.I16, 1, 160, 10000000, 16000, 1, false);
            owned.suspend(HostPcmStream.Suspension.ROUTE_CHANGED);
            expect(5, () -> owned.accept(i16, Format.I16, 1, 320, 20000000, 16000, 1, false));
            expect(8, () -> owned.resume(1));
            owned.resume(2);
            expect(8, () -> owned.accept(i16, Format.I16, 1, 320, 20000000, 16000, 1, true));
            expect(9, () -> owned.accept(f32, Format.F32, 2, 0, 20000000, 24000, 2, false));
            f32.position(1);
            f32.limit(1917);
            expect(2, () -> owned.accept(f32, Format.F32, 2, 0, 20000000, 24000, 2, true));
            f32.clear();
            f32.limit(1919);
            expect(3, () -> owned.accept(f32, Format.F32, 2, 0, 20000000, 24000, 2, true));
            f32.clear();
            expect(2, () -> owned.accept(f32, Format.F32, 2, 0, -1, 24000, 2, true));
            owned.accept(f32, Format.F32, 2, 0, 20000000, 24000, 2, true);
            owned.fault(HostPcmStream.Fault.PERMISSION_DENIED);
            expect(6, () -> owned.resume(3));
            owned.reset();
            expect(7, () -> owned.accept(f32, Format.F32, 2, 240, 30000000, 24000, 2, false));
            owned.resume(3);
            owned.accept(i16, Format.I16, 3, 0, 30000000, 16000, 1, true);
        }
        stream.close();
        try {
            stream.reset();
            throw new AssertionError("Used a closed stream");
        } catch (IllegalStateException closed) {
            if (closed instanceof HostPcmStream.PcmException) throw closed;
        }
        System.out.println("Host PCM JNI lifecycle passed");
    }
}
