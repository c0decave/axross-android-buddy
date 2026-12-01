package io.github.c0decave.axross.dnsobserver;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

import java.util.Random;
import org.junit.Test;

public class DnsPacketTest {
    /** A response for example.com A with one answer (a pointer to the question's name). */
    static final byte[] RESPONSE = {
        0x12, 0x34, (byte) 0x81, (byte) 0x80, 0, 1, 0, 1, 0, 0, 0, 0,
        7, 'e', 'x', 'a', 'm', 'p', 'l', 'e', 3, 'c', 'o', 'm', 0, 0, 1, 0, 1,
        (byte) 0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, (byte) 184, (byte) 216, 34,
    };

    @Test
    public void aResponse() {
        DnsPacket p = DnsPacket.parse(RESPONSE);
        assertNotNull(p);
        assertEquals(0x1234, p.id);
        assertEquals("example.com", p.qname);
        assertEquals(1, p.qtype);
        assertEquals(0, p.rcode);
        assertEquals("93.184.216.34", p.answers.get(0));
    }

    @Test
    public void aLoopOfPointersIsNull() {
        byte[] b = RESPONSE.clone();
        b[12] = (byte) 0xc0;
        b[13] = 12;
        assertNull(DnsPacket.parse(b));
    }

    @Test
    public void randomBytesNeverThrow() {
        Random r = new Random(7);
        for (int i = 0; i < 20000; i++) {
            byte[] b = RESPONSE.clone();
            for (int k = 0; k < 4; k++) {
                b[r.nextInt(b.length)] = (byte) r.nextInt(256);
            }
            DnsPacket.parse(b);
            byte[] junk = new byte[r.nextInt(64)];
            r.nextBytes(junk);
            DnsPacket.parse(junk);
        }
    }

    @Test
    public void aReplyPacketRoundTrips() {
        byte[] q = new IpUdpFixture().query(RESPONSE);
        IpUdp u = IpUdp.parse(q, q.length);
        assertNotNull(u);
        assertEquals(53, u.dstPort);
        byte[] reply = u.reply(RESPONSE);
        IpUdp back = IpUdp.parse(reply, reply.length);
        assertNotNull(back);
        assertEquals(u.dstPort, back.srcPort);
        assertEquals(RESPONSE.length, back.payload.length);
    }

    /** A query packet: 10.0.0.2:40000 -> 10.111.222.1:53. */
    static final class IpUdpFixture {
        byte[] query(byte[] dns) {
            int ulen = 8 + dns.length;
            byte[] p = new byte[20 + ulen];
            p[0] = 0x45;
            p[2] = (byte) (p.length >> 8);
            p[3] = (byte) p.length;
            p[8] = 64;
            p[9] = 17;
            p[12] = 10; p[13] = 0; p[14] = 0; p[15] = 2;
            p[16] = 10; p[17] = 111; p[18] = (byte) 222; p[19] = 1;
            p[20] = (byte) (40000 >> 8); p[21] = (byte) 40000;
            p[22] = 0; p[23] = 53;
            p[24] = (byte) (ulen >> 8); p[25] = (byte) ulen;
            System.arraycopy(dns, 0, p, 28, dns.length);
            return p;
        }
    }
}
