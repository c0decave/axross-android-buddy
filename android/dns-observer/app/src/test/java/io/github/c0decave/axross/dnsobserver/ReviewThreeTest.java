package io.github.c0decave.axross.dnsobserver;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.net.InetAddress;
import java.util.Arrays;
import java.util.List;
import org.junit.Test;

/** Buddy review 3: J4 (the budget from arrival), J6 (the OPT record kept). */
public class ReviewThreeTest {
    /** {@code n} A records, an additional TXT-ish record, then an OPT record (EDNS, 4096). */
    static byte[] answerWithOpt(int n) {
        byte[] head = Arrays.copyOf(ReviewOneTest.QUERY, ReviewOneTest.QUERY.length);
        head[2] = (byte) 0x81;
        head[3] = (byte) 0x80;
        head[6] = (byte) (n >> 8);
        head[7] = (byte) n;
        head[10] = 0;
        head[11] = 2;
        byte[] rr = {(byte) 0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 0, 1};
        byte[] add = {(byte) 0xc0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 100};
        byte[] opt = {0, 0, 41, 0x10, 0, 0, 0, 0, 0, 0, 0};
        byte[] out = Arrays.copyOf(head, head.length + n * rr.length + add.length + 100 + opt.length);
        int at = head.length;
        for (int i = 0; i < n; i++) {
            System.arraycopy(rr, 0, out, at, rr.length);
            at += rr.length;
        }
        System.arraycopy(add, 0, out, at, add.length);
        at += add.length + 100;
        System.arraycopy(opt, 0, out, at, opt.length);
        return out;
    }

    /** J6: a reply cut to fit keeps its OPT record (RFC 6891), last, counted. */
    @Test
    public void aFittedReplyKeepsItsOptRecord() {
        byte[] a = answerWithOpt(40);
        int size = 512;
        byte[] r = DnsPacket.fit(a, size);
        assertNotNull(r);
        assertTrue(r.length <= size);
        assertEquals("ARCOUNT", 1, ((r[10] & 0xff) << 8) | (r[11] & 0xff));
        byte[] tail = Arrays.copyOfRange(r, r.length - 11, r.length);
        assertEquals(41, ((tail[1] & 0xff) << 8) | (tail[2] & 0xff));
        assertEquals("the extended RCODE / version bytes kept", 0, tail[5]);
        DnsPacket p = DnsPacket.parse(r);
        assertNotNull(p);
        // not every answer fits: TC set
        assertTrue((r[2] & 0x02) != 0);
        // the whole answer fits: TC clear, OPT still there
        byte[] small = DnsPacket.fit(answerWithOpt(3), 140 + 11);
        assertNotNull(small);
        assertEquals(0, small[2] & 0x02);
        assertEquals(1, small[11]);
    }

    /** J4: no time left (the query waited its 4 s in the queue): no forwarding at all. */
    @Test
    public void noTimeLeftForwardsNothing() {
        final int[] asked = {0};
        Relay.Upstream up = new Relay.Upstream() {
            @Override
            public List<InetAddress> servers() {
                asked[0]++;
                return Arrays.asList(InetAddress.getLoopbackAddress());
            }

            @Override
            public int port() {
                return 9;
            }

            @Override
            public void bind(java.net.DatagramSocket sock) {
            }

            @Override
            public void bind(java.net.Socket sock) {
            }

            @Override
            public javax.net.ssl.SSLSocketFactory tls() {
                return null;
            }

            @Override
            public String tlsName() {
                return null;
            }

            @Override
            public List<InetAddress> tlsServers() {
                return null;
            }

            @Override
            public int tlsPort() {
                return 853;
            }
        };
        long t0 = System.nanoTime();
        assertNull(Relay.forward(up, ReviewOneTest.QUERY, 0));
        assertTrue("waited", (System.nanoTime() - t0) / 1_000_000L < 500);
    }
}
