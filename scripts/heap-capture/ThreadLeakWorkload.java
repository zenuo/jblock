import java.util.ArrayList;
import java.util.List;
import java.util.Timer;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Thread and leak shapes for the heap thread / leak-suspect analysis (feat-097,
 * docs/design/heap-thread-leak-analysis.md). Builds the shapes, prints
 * {@code READY}, then sleeps so scripts/capture-heap-dumps.sh can dump a
 * quiescent heap. Fixed sizes so tests (and Eclipse MAT) can be compared exactly:
 *
 * <pre>
 *   jblock-holder       thread whose frame level3() holds a 2 MiB byte[] local
 *   jblock-tl-owner     thread with 3 live ThreadLocal values (256 KiB each) and
 *                       5 stale entries (keys collected, 64 KiB values still held)
 *   pool-N-thread-1     30 single-thread pools never shut down; 10 kept in POOLS,
 *                       20 orphaned; each worker holds a 96 KiB ThreadLocal value
 *   jblock-timer-N      3 Timers, dropped
 *   jblock-finished     a terminated Thread still referenced from FINISHED
 *   ACCUMULATOR         static ArrayList of 20,000 Item (each with byte[192])
 * </pre>
 *
 * Java 8 source level so the same class runs on temurin-8 and 21.
 */
public final class ThreadLeakWorkload {
    static final List<Item> ACCUMULATOR = new ArrayList<>();
    static final List<ExecutorService> POOLS = new ArrayList<>();
    static Thread FINISHED;
    static volatile Object sink;

    static final ThreadLocal<byte[]> POOL_LOCAL = new ThreadLocal<>();
    static final List<ThreadLocal<byte[]>> LIVE_LOCALS = new ArrayList<>();

    static final class Item {
        final int id;
        final byte[] payload = new byte[192];

        Item(int id) {
            this.id = id;
        }
    }

    static final CountDownLatch NEVER = new CountDownLatch(1);

    static void park() {
        try {
            NEVER.await();
        } catch (InterruptedException ignored) {
            // exit
        }
    }

    static final class Holder implements Runnable {
        final CountDownLatch ready;

        Holder(CountDownLatch ready) {
            this.ready = ready;
        }

        public void run() {
            level1();
        }

        void level1() {
            level2();
        }

        void level2() {
            level3();
        }

        void level3() {
            byte[] big = new byte[2 << 20];
            big[0] = 1;
            ready.countDown();
            park();
            sink = big; // keeps `big` live in this frame for the dump
        }
    }

    public static void main(String[] args) throws Exception {
        for (int i = 0; i < 20_000; i++) {
            ACCUMULATOR.add(new Item(i));
        }

        CountDownLatch ready = new CountDownLatch(2);
        Thread holder = new Thread(new Holder(ready), "jblock-holder");
        holder.setDaemon(true);
        holder.start();

        Thread owner = new Thread(() -> {
            for (int i = 0; i < 3; i++) {
                ThreadLocal<byte[]> tl = new ThreadLocal<>();
                tl.set(new byte[256 << 10]);
                LIVE_LOCALS.add(tl);
            }
            // Keys only weakly reachable: the dump-time GC clears them, the values stay (stale entries).
            for (int i = 0; i < 5; i++) {
                new ThreadLocal<byte[]>().set(new byte[64 << 10]);
            }
            ready.countDown();
            park();
        }, "jblock-tl-owner");
        owner.setDaemon(true);
        owner.start();
        ready.await();

        CountDownLatch started = new CountDownLatch(30);
        for (int i = 0; i < 30; i++) {
            ExecutorService pool = Executors.newFixedThreadPool(1);
            pool.submit(() -> {
                POOL_LOCAL.set(new byte[96 << 10]);
                started.countDown();
            });
            if (i % 3 == 0) {
                POOLS.add(pool); // still referenced: not orphaned
            }
        }
        started.await();

        for (int i = 0; i < 3; i++) {
            new Timer("jblock-timer-" + i, true).schedule(new java.util.TimerTask() {
                public void run() {
                }
            }, 3_600_000L);
        }

        FINISHED = new Thread(() -> sink = "done", "jblock-finished");
        FINISHED.start();
        FINISHED.join();

        System.out.println("READY");
        System.out.flush();
        Thread.sleep(Long.getLong("jblock.sleepMillis", 600_000L));
    }
}
