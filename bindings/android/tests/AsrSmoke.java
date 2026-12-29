import java.io.BufferedInputStream;
import java.io.EOFException;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.FutureTask;
import org.speechruntime.AsrSession;
import org.speechruntime.AsrSession.AsrException;
import org.speechruntime.AsrSession.Drain;

/** Headless TinyASR check. Only the completed synthetic speech session goes to stdout. */
public final class AsrSmoke {
    private long samples;
    private int sequence;
    private boolean partial;
    private boolean commit;
    private boolean finished;

    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void expect(int status, Runnable call) {
        try {
            call.run();
            throw new AssertionError("Expected status " + status);
        } catch (AsrException error) {
            if (error.status != status) throw error;
        }
    }

    // Match the C caller's irregular 997-sample pushes. Keep a NaN outside the lent range.
    private static boolean read(InputStream input, ByteBuffer pcm) throws IOException {
        pcm.clear();
        pcm.putFloat(Float.NaN);
        while (pcm.hasRemaining()) {
            int low = input.read();
            if (low < 0) break;
            int high = input.read();
            if (high < 0) throw new EOFException("Incomplete signed 16-bit sample");
            pcm.putFloat((short)(low | (high << 8)) / 32768.0f);
        }
        pcm.flip();
        pcm.position(Float.BYTES);
        return pcm.hasRemaining();
    }

    private static void cancel(String dir, String language, String path, ByteBuffer pcm) throws Exception {
        AsrSession session = AsrSession.open(dir, language, 1);
        try (AsrSession owned = session;
             InputStream input = new BufferedInputStream(new FileInputStream(path))) {
            FutureTask<Void> other = new FutureTask<>(() -> {
                expect(AsrException.WRONG_THREAD, owned::cancel);
                expect(AsrException.WRONG_THREAD, owned::close);
            }, null);
            new Thread(other).start();
            other.get();

            // Leave the first batch unread. Both push and finish must reject more work.
            while (read(input, pcm)) {
                try {
                    owned.push(pcm);
                } catch (AsrException error) {
                    if (error.status != AsrException.BACKPRESSURE) throw error;
                    break;
                }
            }
            expect(AsrException.BACKPRESSURE, owned::finish);
            owned.cancel();
            owned.cancel();
            expect(AsrException.INVALID_STATE, owned::finish);
            List<String> pending = new ArrayList<>();
            check(owned.drain(pending::add) == Drain.DONE, "cancel did not terminate");
            check(pending.size() >= 2, "lost unread observations");
            for (int i = 0; i < pending.size(); ++i) {
                String line = pending.get(i);
                check(line.contains("\"sequence\":" + (i + 1) + ","), "cancel sequence");
                check(line.contains("\"type\":\"cancelled\"") == (i == pending.size() - 1), "cancel order");
            }
        }
        session.close();
        try {
            session.cancel();
            throw new AssertionError("Used closed session");
        } catch (IllegalStateException closed) {
            if (closed instanceof AsrException) throw closed;
        }
    }

    private void event(String line) {
        check(!finished && line.endsWith("\n") && line.indexOf('\0') < 0, "invalid JSONL boundary");
        check(line.contains("\"sequence\":" + (++sequence) + ","), "event sequence");
        check(line.contains("\"source_time_ns\":" + samples * 62500 + ","), "source cursor");
        check(line.indexOf('\uFFFD') < 0, "corrupt UTF-8");
        if (line.contains("\"type\":\"partial\"") && !line.contains("\"raw_text\":\"\"")) partial = true;
        if (line.contains("\"type\":\"commit\"")) commit = true;
        if (line.contains("\"type\":\"final\"")) {
            check(line.contains("\"stable_text\":\"") && !line.contains("\"stable_text\":\"\""), "empty final");
            if (line.contains("\"language\":\"zh-")) {
                check(line.matches("(?s).*[\u4e00-\u9fff].*"), "missing Chinese text");
            }
            finished = true;
        }
        byte[] bytes = line.getBytes(StandardCharsets.UTF_8);
        System.out.write(bytes, 0, bytes.length);
    }

    private void recognize(String dir, String language, String path, ByteBuffer pcm) throws IOException {
        try (AsrSession session = AsrSession.open(dir, language, 1);
             InputStream input = new BufferedInputStream(new FileInputStream(path))) {
            check(session.drain(this::event) == Drain.EMPTY, "new stream");
            pcm.clear();
            pcm.limit(5);
            expect(AsrException.INVALID_FRAME, () -> session.push(pcm));
            pcm.position(1);
            expect(AsrException.INVALID_ARGUMENT, () -> session.push(pcm));
            pcm.clear();
            pcm.putFloat(0, Float.NaN);
            expect(AsrException.INVALID_ARGUMENT, () -> session.push(pcm));
            while (read(input, pcm)) {
                int limit = pcm.limit();
                session.push(pcm);
                check(pcm.position() == Float.BYTES && pcm.limit() == limit, "modified input range");
                samples += pcm.remaining() / Float.BYTES;
                pcm.putFloat(pcm.position(), Float.NaN);
                check(session.drain(this::event) == Drain.EMPTY, "premature terminal");
            }
            session.finish();
            session.finish();
            session.cancel();
            check(session.drain(this::event) == Drain.DONE, "finish did not terminate");
            pcm.clear();
            expect(AsrException.INVALID_STATE, () -> session.push(pcm));
            check(partial && commit && finished, "expected partial, commit and final");
            check(!System.out.checkError(), "failed writing trace");
            System.err.println("ASR JNI passed " + language + " samples=" + samples + " events=" + sequence);
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length == 1 && args[0].equals("--model-free")) {
            String missing = new java.io.File(System.getProperty("java.io.tmpdir"),
                    java.util.UUID.randomUUID().toString()).getAbsolutePath();
            expect(AsrException.INVALID_ARGUMENT, () -> AsrSession.open(".", "en", 1));
            expect(AsrException.INVALID_ARGUMENT, () -> AsrSession.open(missing, "zh-Hans", 33));
            expect(AsrException.INVALID_ARGUMENT, () -> AsrSession.open(missing, "en\0", 1));
            expect(AsrException.MODEL_ERROR, () -> AsrSession.open(missing + "/\uD83D\uDE80", "zh-Hant", 1));
            System.out.println("ASR JNI model-free checks passed");
            return;
        }
        if (args.length != 3) {
            throw new IllegalArgumentException("AsrSmoke --model-free | ABSOLUTE_MODEL_DIR LANGUAGE SYNTHETIC_MONO_16K_S16LE.pcm");
        }
        expect(AsrException.INVALID_ARGUMENT, () -> AsrSession.open(args[0], "en\0", 1));
        // A supplementary code point must survive UTF-8 validation and reach the file lookup.
        expect(AsrException.MODEL_ERROR, () -> AsrSession.open(args[0] + "/\uD83D\uDE80", "en", 1));
        ByteBuffer pcm = ByteBuffer.allocateDirect(998 * Float.BYTES).order(ByteOrder.nativeOrder());
        cancel(args[0], args[1], args[2], pcm);
        new AsrSmoke().recognize(args[0], args[1], args[2], pcm);
    }
}
