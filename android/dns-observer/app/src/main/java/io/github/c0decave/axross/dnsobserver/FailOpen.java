package io.github.c0decave.axross.dnsobserver;

/**
 * When observing must stop so the phone gets its normal DNS back (buddy
 * review 1, H5): the network's resolvers have not answered for a while, or
 * there has been no network to forward to. A short gap (a Wi-Fi to mobile
 * handover) is ridden out with SERVFAIL answers; a lasting one ends the
 * VPN, and with it the VPN's DNS setting. Plain Java, unit tested; times
 * in milliseconds of a monotonic clock.
 */
final class FailOpen {
    /** Failed queries in a row before stopping is considered... */
    static final int MAX_FAILS = 8;
    /** ...and for at least this long. */
    static final long FAIL_MS = 5_000;
    /** No network to forward to for this long: stop. */
    static final long NO_NETWORK_MS = 10_000;

    private int fails;
    private long firstFail = -1;
    private long noNetworkSince = -1;

    /** An answer came. */
    synchronized void ok() {
        fails = 0;
        firstFail = -1;
    }

    /** A query got no answer; true when observing must stop now. */
    synchronized boolean failed(long now) {
        if (fails++ == 0) {
            firstFail = now;
        }
        return fails >= MAX_FAILS && now - firstFail >= FAIL_MS;
    }

    /** The network came or went; true when observing must stop now. */
    synchronized boolean network(boolean present, long now) {
        if (present) {
            noNetworkSince = -1;
            return false;
        }
        if (noNetworkSince < 0) {
            noNetworkSince = now;
        }
        return now - noNetworkSince >= NO_NETWORK_MS;
    }
}
