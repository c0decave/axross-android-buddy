package io.github.c0decave.axross.dnsobserver;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import javax.net.ssl.SSLSocketFactory;
import org.junit.Test;

/**
 * Buddy review 1, H5/H6/M15: SERVFAIL instead of silence, IPv6, TCP reset,
 * fail-open timing, and the relay's own socket per query (a reply from
 * anyone else, or to another question, is never taken).
 */
public class ReviewOneTest {
    static final byte[] QUERY = {
        0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0,
        7, 'e', 'x', 'a', 'm', 'p', 'l', 'e', 3, 'c', 'o', 'm', 0, 0, 1, 0, 1,
    };

    static byte[] answerTo(byte[] q, boolean tc) {
        byte[] a = Arrays.copyOf(DnsPacketTest.RESPONSE, DnsPacketTest.RESPONSE.length);
        a[0] = q[0];
        a[1] = q[1];
        if (tc) {
            a[2] |= 0x02;
        }
        return a;
    }

    // --- DNS messages ---

    @Test
    public void servfailKeepsTheQuestion() {
        byte[] f = DnsPacket.servfail(QUERY);
        assertNotNull(f);
        DnsPacket p = DnsPacket.parse(f);
        assertNotNull(p);
        assertTrue(p.response);
        assertEquals(2, p.rcode);
        assertEquals(0x1234, p.id);
        assertEquals("example.com", p.qname);
        assertTrue(DnsPacket.answers(QUERY, f));
        // a response is never answered
        assertNull(DnsPacket.servfail(f));
        assertNull(DnsPacket.servfail(new byte[5]));
    }

    @Test
    public void anAnswerMustAnswerThisQuestion() {
        byte[] a = answerTo(QUERY, false);
        assertTrue(DnsPacket.answers(QUERY, a));
        byte[] otherId = a.clone();
        otherId[1] = 0x35;
        assertFalse(DnsPacket.answers(QUERY, otherId));
        byte[] otherName = a.clone();
        otherName[13] = 'x';
        assertFalse(DnsPacket.answers(QUERY, otherName));
        byte[] upper = a.clone();
        upper[13] = 'E';
        assertTrue("0x20 case echo", DnsPacket.answers(QUERY, upper));
        assertFalse("a query is no answer", DnsPacket.answers(QUERY, QUERY));
    }

    @Test
    public void truncationAndEdnsSize() {
        assertTrue(DnsPacket.truncated(answerTo(QUERY, true)));
        assertFalse(DnsPacket.truncated(answerTo(QUERY, false)));
        assertEquals(512, DnsPacket.udpSize(QUERY));
        byte[] edns = Arrays.copyOf(QUERY, QUERY.length + 11);
        edns[11] = 1; // one additional record: OPT, size 4096
        int at = QUERY.length;
        edns[at] = 0;
        edns[at + 1] = 0;
        edns[at + 2] = 41;
        edns[at + 3] = 0x10;
        edns[at + 4] = 0;
        assertEquals(4096, DnsPacket.udpSize(edns));
    }

    // --- packets on the TUN ---

    static int checksum(byte[] p, int from, int len, int acc) {
        return IpUdp.fold(IpUdp.sum(p, from, len, acc));
    }

    @Test
    public void ipv6QueriesAreAnsweredWithAValidChecksum() {
        byte[] dns = QUERY;
        int ulen = 8 + dns.length;
        byte[] p = new byte[40 + ulen];
        p[0] = 0x60;
        p[4] = (byte) (ulen >> 8);
        p[5] = (byte) ulen;
        p[6] = 17;
        p[7] = 64;
        p[8] = (byte) 0xfd;
        p[23] = 2;
        p[24] = (byte) 0xfd;
        p[39] = 1;
        p[40] = (byte) 0x9c;
        p[41] = 0x40;
        p[43] = 53;
        p[44] = (byte) (ulen >> 8);
        p[45] = (byte) ulen;
        System.arraycopy(dns, 0, p, 48, dns.length);
        IpUdp u = IpUdp.parse(p, p.length);
        assertNotNull(u);
        assertTrue(u.v6);
        assertEquals(53, u.dstPort);
        assertArrayEquals(dns, u.payload);
        byte[] a = answerTo(dns, false);
        byte[] r = u.reply(a);
        IpUdp back = IpUdp.parse(r, r.length);
        assertNotNull(back);
        assertArrayEquals(u.dst, back.src);
        assertEquals(53, back.srcPort);
        assertArrayEquals(a, back.payload);
        // the UDP checksum over the IPv6 pseudo header sums to zero
        int rl = 8 + a.length;
        int pseudo = IpUdp.sum(r, 8, 32, 0) + 17 + rl;
        assertEquals(0, checksum(r, 40, rl, pseudo));
    }

    @Test
    public void ipv4ChecksumsAreValid() {
        byte[] q = new DnsPacketTest.IpUdpFixture().query(QUERY);
        IpUdp u = IpUdp.parse(q, q.length);
        byte[] r = u.reply(answerTo(QUERY, false));
        assertEquals(0, checksum(r, 0, 20, 0));
        int rl = r.length - 20;
        assertEquals(0, checksum(r, 20, rl, IpUdp.sum(r, 12, 8, 0) + 17 + rl));
    }

    @Test
    public void tcpToTheResolverIsResetAtOnce() {
        // a SYN 10.0.0.2:40001 -> 10.111.222.1:853, seq 1000
        byte[] p = new byte[40];
        p[0] = 0x45;
        p[3] = 40;
        p[8] = 64;
        p[9] = 6;
        p[12] = 10; p[15] = 2;
        p[16] = 10; p[17] = 111; p[18] = (byte) 222; p[19] = 1;
        p[20] = (byte) (40001 >> 8); p[21] = (byte) 40001;
        p[22] = 0x03; p[23] = 0x55;
        p[26] = 0x03; p[27] = (byte) 0xe8;
        p[32] = 0x50;
        p[33] = IpTcp.SYN;
        IpTcp t = IpTcp.parse(p, p.length);
        assertNotNull(t);
        assertEquals(853, t.dstPort);
        byte[] r = t.reset();
        assertNotNull(r);
        IpTcp back = IpTcp.parse(r, r.length);
        assertEquals(IpTcp.RST | IpTcp.ACK, back.flags);
        assertEquals(1001, back.ack);
        assertEquals(40001, back.dstPort);
        assertEquals(0, checksum(r, 0, 20, 0));
        assertEquals(0, checksum(r, 20, 20, IpUdp.sum(r, 12, 8, 0) + 6 + 20));
        // a reset is never answered
        assertNull(back.reset());
    }

    // --- failing open ---

    @Test
    public void aLastingFailureStopsAShortOneDoesNot() {
        FailOpen f = new FailOpen();
        for (int i = 0; i < 20; i++) {
            assertFalse("a burst within 5 s", f.failed(1000 + i * 100));
        }
        assertTrue(f.failed(7000));
        f.ok();
        assertFalse(f.failed(8000));
        assertFalse(f.network(false, 0));
        assertFalse(f.network(false, 9_000));
        assertFalse(f.network(true, 9_500));
        assertFalse(f.network(false, 10_000));
        assertTrue(f.network(false, 20_000));
    }

    // --- the relay ---

    static Relay.Upstream local(final int port, final SSLSocketFactory tls, final String name) {
        return local(port, port, tls, name);
    }

    static Relay.Upstream local(final int port, final int tlsPort, final SSLSocketFactory tls,
            final String name) {
        return new Relay.Upstream() {
            public List<InetAddress> servers() {
                return Collections.singletonList(InetAddress.getLoopbackAddress());
            }
            public int port() {
                return port;
            }
            public void bind(DatagramSocket s) {
            }
            public void bind(Socket s) {
            }
            public SSLSocketFactory tls() {
                return tls;
            }
            public String tlsName() {
                return name;
            }
            public int tlsPort() {
                return tlsPort;
            }
            public List<InetAddress> tlsServers() {
                return servers();
            }
        };
    }

    /** A resolver that first sends a wrong answer, then the right one. */
    @Test
    public void onlyTheAnswerToThisQueryIsTaken() throws Exception {
        try (DatagramSocket server = new DatagramSocket(0, InetAddress.getLoopbackAddress());
                DatagramSocket spoofer = new DatagramSocket(0, InetAddress.getLoopbackAddress())) {
            Thread t = new Thread(() -> {
                try {
                    DatagramPacket in = new DatagramPacket(new byte[512], 512);
                    server.receive(in);
                    byte[] q = Arrays.copyOf(in.getData(), in.getLength());
                    // from another port: never taken
                    byte[] good = answerTo(q, false);
                    spoofer.send(new DatagramPacket(good, good.length, in.getSocketAddress()));
                    // another id from the right port: never taken
                    byte[] wrong = good.clone();
                    wrong[1] ^= 1;
                    server.send(new DatagramPacket(wrong, wrong.length, in.getSocketAddress()));
                    server.send(new DatagramPacket(good, good.length, in.getSocketAddress()));
                } catch (IOException e) {
                    // test fails below
                }
            });
            t.start();
            byte[] a = Relay.forward(local(server.getLocalPort(), null, null), QUERY);
            t.join();
            assertNotNull(a);
            assertTrue(DnsPacket.answers(QUERY, a));
        }
    }

    @Test
    public void aSilentResolverIsNullNotAHang() throws Exception {
        try (DatagramSocket server = new DatagramSocket(0, InetAddress.getLoopbackAddress())) {
            long t0 = System.nanoTime();
            assertNull(Relay.forward(local(server.getLocalPort(), null, null), QUERY));
            long ms = (System.nanoTime() - t0) / 1_000_000;
            assertTrue(ms < Relay.TIMEOUT_MS * 2 + 500);
        }
        assertNull("no resolver", Relay.forward(new Relay.Upstream() {
            public List<InetAddress> servers() {
                return Collections.emptyList();
            }
            public int port() {
                return 53;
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
                return Collections.emptyList();
            }
        }, QUERY));
    }

    /** A truncated answer is fetched again over TCP. */
    @Test
    public void aTruncatedAnswerIsFetchedOverTcp() throws Exception {
        try (ServerSocket tcp = new ServerSocket(0, 1, InetAddress.getLoopbackAddress());
                DatagramSocket udp = new DatagramSocket(tcp.getLocalPort(), InetAddress.getLoopbackAddress())) {
            Thread t = new Thread(() -> {
                try {
                    DatagramPacket in = new DatagramPacket(new byte[512], 512);
                    udp.receive(in);
                    byte[] q = Arrays.copyOf(in.getData(), in.getLength());
                    byte[] tc = answerTo(q, true);
                    udp.send(new DatagramPacket(tc, tc.length, in.getSocketAddress()));
                    try (Socket c = tcp.accept()) {
                        DataInputStream din = new DataInputStream(c.getInputStream());
                        byte[] q2 = new byte[din.readUnsignedShort()];
                        din.readFully(q2);
                        byte[] whole = answerTo(q2, false);
                        OutputStream o = c.getOutputStream();
                        o.write(new byte[] {(byte) (whole.length >> 8), (byte) whole.length});
                        o.write(whole);
                        o.flush();
                    }
                } catch (IOException e) {
                    // test fails below
                }
            });
            t.start();
            byte[] a = Relay.forward(local(tcp.getLocalPort(), null, null), QUERY);
            t.join();
            assertNotNull(a);
            assertFalse(DnsPacket.truncated(a));
        }
    }

    /** Strict Private DNS: when TLS fails, nothing goes out in the clear. */
    @Test
    public void strictPrivateDnsNeverFallsBackToCleartext() throws Exception {
        try (ServerSocket tls = new ServerSocket(0, 1, InetAddress.getLoopbackAddress());
                DatagramSocket udp = new DatagramSocket(0, InetAddress.getLoopbackAddress())) {
            // (a TCP server that is no TLS server: the handshake fails)
            Thread t = new Thread(() -> {
                try (Socket c = tls.accept()) {
                    c.getOutputStream().write("not TLS".getBytes());
                } catch (IOException e) {
                    // fine
                }
            });
            t.start();
            udp.setSoTimeout(300);
            Relay.Upstream up = local(udp.getLocalPort(), tls.getLocalPort(),
                    (SSLSocketFactory) SSLSocketFactory.getDefault(), "dns.example");
            assertNull(Relay.forward(up, QUERY));
            t.join();
            try {
                udp.receive(new DatagramPacket(new byte[512], 512));
                throw new AssertionError("a cleartext query went out");
            } catch (java.net.SocketTimeoutException expected) {
                // nothing in the clear
            }
        }
    }
}
