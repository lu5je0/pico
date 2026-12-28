package io.pico.android;

/** Per-tab backoff. Only the activity thread mutates this state. */
final class Reconnect {
    private int failures;
    private long due = -1;
    private long connectedAt = -1;

    boolean pending() { return due >= 0; }
    long remaining(long now) { return Math.max(0, due - now); }
    void cancel() { due = -1; }
    void reset() { cancel(); failures = 0; connectedAt = -1; }
    void connected(long now) { cancel(); connectedAt = now; }

    void schedule(long now) {
        // A verified attach ends the previous outage. Keep a small delay for
        // flapping connections without carrying a 15 s penalty into a new one.
        if (connectedAt >= 0)
            failures = now - connectedAt >= 30_000 ? 0 : Math.min(failures, 1);
        connectedAt = -1;
        due = now + Math.min(15, 1 << failures) * 1000L;
        failures = Math.min(4, failures + 1);
    }
    void available(long now) {
        if (pending()) due = now;
    }
}
