import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;

/**
 * Large heap held through thread stacks (feat-102): the leak suspects of a
 * multi-GB dump are threads and their locals, so the complete stacks of the
 * largest suspects can be checked at scale. Run by
 * `scripts/capture-heap-dumps.sh stacks [MB]` (local corpus, never committed).
 *
 * jblock.scaleMB (default 3584) is split between
 *   - jblock-batch-loader: an ArrayList of byte[] chunks in a local of loadBatch() (35%)
 *   - jblock-report-builder: a HashMap in a local of buildReport() (25%)
 *   - jblock-session-worker: a ThreadLocal value (20%)
 *   - a static cache that main() also keeps in a local (20%)
 * Java 8 source level.
 */
public final class StackLeakWorkload {
    static List<byte[]> cache;
    static final ThreadLocal<List<byte[]>> SESSION = new ThreadLocal<>();
    static final CountDownLatch NEVER = new CountDownLatch(1);
    static final int CHUNK = Integer.getInteger("jblock.chunk", 4096);

    static List<byte[]> chunks(long bytes) {
        List<byte[]> out = new ArrayList<>();
        for (long n = 0; n < bytes; n += CHUNK) {
            byte[] b = new byte[CHUNK];
            b[0] = (byte) n;
            out.add(b);
        }
        return out;
    }

    static void park() {
        try {
            NEVER.await();
        } catch (InterruptedException ignored) {
            // exit
        }
    }

    static final class BatchLoader {
        final long bytes;
        final CountDownLatch ready;

        BatchLoader(long bytes, CountDownLatch ready) {
            this.bytes = bytes;
            this.ready = ready;
        }

        void run() {
            loadBatch();
        }

        void loadBatch() {
            List<byte[]> batch = chunks(bytes);
            parseRecords(batch.size());
            batch.clear();
        }

        void parseRecords(int count) {
            ready.countDown();
            park();
        }
    }

    static final class ReportBuilder {
        final long bytes;
        final CountDownLatch ready;

        ReportBuilder(long bytes, CountDownLatch ready) {
            this.bytes = bytes;
            this.ready = ready;
        }

        void buildReport() {
            Map<Integer, byte[]> rows = new HashMap<>();
            int i = 0;
            for (long n = 0; n < bytes; n += CHUNK) {
                rows.put(i++, new byte[CHUNK]);
            }
            render(rows.size());
            rows.clear();
        }

        void render(int rows) {
            ready.countDown();
            park();
        }
    }

    public static void main(String[] args) throws Exception {
        long total = Long.getLong("jblock.scaleMB", 3584L) * 1024 * 1024;
        CountDownLatch ready = new CountDownLatch(3);

        Thread loader = new Thread(() -> new BatchLoader(total * 35 / 100, ready).run(), "jblock-batch-loader");
        Thread builder = new Thread(() -> new ReportBuilder(total * 25 / 100, ready).buildReport(), "jblock-report-builder");
        Thread session = new Thread(() -> {
            SESSION.set(chunks(total * 20 / 100));
            ready.countDown();
            park();
        }, "jblock-session-worker");
        for (Thread t : new Thread[] {loader, builder, session}) {
            t.setDaemon(true);
            t.start();
        }
        List<byte[]> local = chunks(total * 20 / 100);
        cache = local;
        ready.await();

        System.out.println("READY");
        System.out.flush();
        Thread.sleep(Long.getLong("jblock.sleepMillis", 600_000L));
        System.out.println(local.size());
    }
}
