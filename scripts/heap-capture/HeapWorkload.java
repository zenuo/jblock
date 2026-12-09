import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;

/**
 * Deterministic heap shapes for HPROF capture (feat-083).
 *
 * Builds a known object graph, prints {@code READY}, then sleeps so
 * scripts/capture-heap-dumps.sh can take {@code jcmd GC.heap_dump} and
 * {@code GC.class_histogram} of a quiescent heap. Counts are system
 * properties so tests can assert exact instance numbers:
 *
 * <pre>
 *   jblock.leakEntries   LeakEntry objects held by a static HashMap (default 2000)
 *   jblock.leakPayload   byte[] length per LeakEntry (default 64)
 *   jblock.dupStrings    distinct String objects with identical content (default 500)
 *   jblock.listLength    nodes in one singly linked list (default 10000)
 *   jblock.bigArrays     long[] arrays of 100_000 elements (default 3)
 *   jblock.threads       parked threads, each with a stack-local Holder (default 4)
 *   jblock.garbage       unreachable Garbage objects created last (default 1000)
 *   jblock.scaleMB       if > 0, size leakEntries so the leak retains ~scaleMB (corpus)
 * </pre>
 *
 * Java 8 source level so the same class runs on temurin-8 and 21.
 */
public final class HeapWorkload {
    static final Map<String, LeakEntry> LEAK = new HashMap<>();
    static final List<String> DUP_STRINGS = new ArrayList<>();
    static Node listHead;
    static final List<long[]> BIG_ARRAYS = new ArrayList<>();
    static volatile Object sink;

    static final class LeakEntry {
        final long id;
        final byte[] payload;
        LeakEntry next;

        LeakEntry(long id, int payload) {
            this.id = id;
            this.payload = new byte[payload];
        }
    }

    static final class Node {
        final int value;
        final Node next;

        Node(int value, Node next) {
            this.value = value;
            this.next = next;
        }
    }

    static final class Holder {
        final String name;
        final int[] data = new int[256];

        Holder(String name) {
            this.name = name;
        }
    }

    static final class Garbage {
        final long a;
        final Object ref;

        Garbage(long a, Object ref) {
            this.a = a;
            this.ref = ref;
        }
    }

    public static void main(String[] args) throws Exception {
        int payload = Integer.getInteger("jblock.leakPayload", 64);
        int scaleMB = Integer.getInteger("jblock.scaleMB", 0);
        int leakEntries = Integer.getInteger("jblock.leakEntries", 2000);
        if (scaleMB > 0) {
            // LeakEntry (~32 B) + byte[] header/payload + HashMap node + key String/byte[] ≈ payload + 160 B.
            leakEntries = (int) Math.min(Integer.MAX_VALUE, (long) scaleMB * 1024 * 1024 / (payload + 160));
        }

        LeakEntry prev = null;
        for (int i = 0; i < leakEntries; i++) {
            LeakEntry e = new LeakEntry(i, payload);
            if (prev != null && (i & 7) != 0) prev.next = e;
            LEAK.put("leak-" + i, e);
            prev = e;
        }

        char[] text = "duplicate-string-content-for-jblock".toCharArray();
        for (int i = 0, n = Integer.getInteger("jblock.dupStrings", 500); i < n; i++) {
            DUP_STRINGS.add(new String(text));
        }

        Node head = null;
        for (int i = Integer.getInteger("jblock.listLength", 10000) - 1; i >= 0; i--) {
            head = new Node(i, head);
        }
        listHead = head;

        for (int i = 0, n = Integer.getInteger("jblock.bigArrays", 3); i < n; i++) {
            long[] a = new long[100_000];
            a[0] = i;
            BIG_ARRAYS.add(a);
        }

        int threads = Integer.getInteger("jblock.threads", 4);
        CountDownLatch started = new CountDownLatch(threads);
        CountDownLatch never = new CountDownLatch(1);
        for (int i = 0; i < threads; i++) {
            final String name = "jblock-worker-" + i;
            Thread t = new Thread(() -> {
                Holder local = new Holder(name);
                started.countDown();
                try {
                    never.await();
                } catch (InterruptedException ignored) {
                    // exit
                }
                sink = local;
            }, name);
            t.setDaemon(true);
            t.start();
        }
        started.await();

        // Unreachable once the loop ends: visible only in `GC.heap_dump -all`.
        Object chain = null;
        for (int i = 0, n = Integer.getInteger("jblock.garbage", 1000); i < n; i++) {
            chain = new Garbage(i, chain);
        }
        chain = null;

        System.out.println("READY");
        System.out.flush();
        Thread.sleep(Long.getLong("jblock.sleepMillis", 600_000L));
    }
}
