package io.github.c0decave.axross.dnsobserver;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.Socket;
import java.util.Arrays;
import java.util.List;
import javax.net.ssl.SSLSocketFactory;
import org.junit.Test;

/** Buddy review 2: N-L-D2, N-L-D4, N-L-D6, N-L-D7. */
public class ReviewTwoTest {
    static final byte[] QUERY = ReviewOneTest.QUERY;

    /** An answer with {@code n} A records and one additional record. */
    static byte[] bigAnswer(int n) {
        byte[] head = Arrays.copyOf(QUERY, QUERY.length);
        head[2] = (byte) 0x81;
        head[3] = (byte) 0x80;
        head[6] = (byte) (n >> 8);
        head[7] = (byte) n;
        head[11] = 1;
        byte[] rr = {(byte) 0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 0, 1};
        byte[] add = {(byte) 0xc0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 100};
        byte[] out = Arrays.copyOf(head, head.length + n * rr.length + add.length + 100);
        int at = head.length;
        for (int i = 0; i < n; i++) {
            System.arraycopy(rr, 0, out, at, rr.length);
            at += rr.length;
        }
        System.arraycopy(add, 0, out, at, add.length);
        return out;
    }

    @Test
    public void aLargeAnswerIsMadeToFitWithItsAnswersWhole() {
        byte[] big = bigAnswer(20); // 29 + 320 + 112 bytes
        assertTrue(big.length > 400);
        byte[] f = DnsPacket.fit(big, 400);
        assertNotNull(f);
        assertTrue(f.length <= 400);
        assertFalse("every answer kept: no TC", DnsPacket.truncated(f));
        DnsPacket p = DnsPacket.parse(f);
        assertEquals(20, p.answers.size());
        // the answers themselves do not fit: as many as fit, TC set
        byte[] g = DnsPacket.fit(bigAnswer(40), 200);
        assertTrue(g.length <= 200);
        assertTrue(DnsPacket.truncated(g));
        assertEquals(10, DnsPacket.parse(g).answers.size());
        // small enough already: as it is
        byte[] small = bigAnswer(1);
        assertTrue(DnsPacket.fit(small, 4096) == small);
    }

    @Test
    public void onlyTheNameIsComparedWithoutCase() {
        byte[] a = ReviewOneTest.answerTo(QUERY, false);
        byte[] upper = a.clone();
        upper[13] = 'E';
        assertTrue(DnsPacket.answers(QUERY, upper));
        // the type's low byte 1 vs 33 ('!' vs 'A'-like folding): not equal
        byte[] type = a.clone();
        type[QUERY.length - 3] = 0x41;
        byte[] qt = QUERY.clone();
        qt[QUERY.length - 3] = 0x61;
        assertFalse(DnsPacket.answers(qt, type));
        // a Latin-1 byte in a label is compared exactly
        byte[] q2 = QUERY.clone();
        q2[13] = (byte) 0xc9;
        byte[] a2 = ReviewOneTest.answerTo(q2, false);
        a2[13] = (byte) 0xe9;
        assertFalse(DnsPacket.answers(q2, a2));
    }

    @Test
    public void aReplyNeverOverflowsItsLengths() {
        byte[] q = new DnsPacketTest.IpUdpFixture().query(QUERY);
        IpUdp u = IpUdp.parse(q, q.length);
        assertEquals(65507, u.maxPayload());
        try {
            u.reply(new byte[65508]);
            fail("an overflowing reply");
        } catch (IllegalArgumentException expected) {
            // refused
        }
        assertEquals(65535, u.reply(new byte[65507]).length);
    }

    /** Three silent resolvers: the query is given up within its deadline. */
    @Test
    public void aDeadResolverFailsWithinTheQueryDeadline() throws Exception {
        try (DatagramSocket a = new DatagramSocket(0, InetAddress.getLoopbackAddress());
                DatagramSocket b = new DatagramSocket(0, InetAddress.getLoopbackAddress());
                DatagramSocket c = new DatagramSocket(0, InetAddress.getLoopbackAddress())) {
            final int port = a.getLocalPort();
            final List<InetAddress> three = Arrays.asList(
                    InetAddress.getLoopbackAddress(), InetAddress.getLoopbackAddress(),
                    InetAddress.getLoopbackAddress());
            Relay.Upstream up = new Relay.Upstream() {
                public List<InetAddress> servers() {
                    return three;
                }
                public int port() {
                    return port;
                }
                public void bind(DatagramSocket s) {
                }
                public void bind(Socket s) {
                }
                public SSLSocketFactory tls() {
                    return null;
                }
                public String tlsName() {
                    return null;
                }
                public int tlsPort() {
                    return 853;
                }
                public List<InetAddress> tlsServers() {
                    return three;
                }
            };
            long t0 = System.nanoTime();
            assertNull(Relay.forward(up, QUERY));
            long ms = (System.nanoTime() - t0) / 1_000_000;
            assertTrue("took " + ms + " ms", ms < Relay.QUERY_MS + 500);
        }
    }
}
