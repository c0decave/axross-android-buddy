package io.github.c0decave.axross.dnsobserver;

/**
 * The IPv4 and IPv6 UDP packets on the TUN: a query's addresses and payload
 * read, an answer's packet made (addresses and ports swapped, checksums
 * computed). Plain Java, unit tested. Anything else (TCP, fragments, IPv6
 * extension headers, lengths that do not fit) is null.
 */
public final class IpUdp {
    /** 4 or 16 bytes. */
    public final byte[] src;
    public final byte[] dst;
    public final boolean v6;
    public int srcPort;
    public int dstPort;
    public byte[] payload;

    private IpUdp(boolean v6) {
        this.v6 = v6;
        src = new byte[v6 ? 16 : 4];
        dst = new byte[v6 ? 16 : 4];
    }

    private static int u16(byte[] p, int at) {
        return ((p[at] & 0xff) << 8) | (p[at + 1] & 0xff);
    }

    public static IpUdp parse(byte[] p, int len) {
        if (p == null || len < 1 || len > p.length) {
            return null;
        }
        int version = (p[0] >> 4) & 0x0f;
        if (version == 4) {
            return parse4(p, len);
        }
        if (version == 6) {
            return parse6(p, len);
        }
        return null;
    }

    private static IpUdp parse4(byte[] p, int len) {
        if (len < 28) {
            return null;
        }
        int ihl = (p[0] & 0x0f) * 4;
        int total = u16(p, 2);
        int frag = ((p[6] & 0x3f) << 8) | (p[7] & 0xff);
        if (ihl < 20 || total > len || total < ihl + 8 || p[9] != 17 || frag != 0) {
            return null;
        }
        IpUdp u = new IpUdp(false);
        System.arraycopy(p, 12, u.src, 0, 4);
        System.arraycopy(p, 16, u.dst, 0, 4);
        return u.udp(p, ihl, total);
    }

    private static IpUdp parse6(byte[] p, int len) {
        if (len < 48) {
            return null;
        }
        int plen = u16(p, 4);
        // (UDP right after the fixed header only: no extension headers)
        if (p[6] != 17 || 40 + plen > len || plen < 8) {
            return null;
        }
        IpUdp u = new IpUdp(true);
        System.arraycopy(p, 8, u.src, 0, 16);
        System.arraycopy(p, 24, u.dst, 0, 16);
        return u.udp(p, 40, 40 + plen);
    }

    private IpUdp udp(byte[] p, int at, int end) {
        srcPort = u16(p, at);
        dstPort = u16(p, at + 2);
        int ulen = u16(p, at + 4);
        if (ulen < 8 || at + ulen > end) {
            return null;
        }
        payload = new byte[ulen - 8];
        System.arraycopy(p, at + 8, payload, 0, ulen - 8);
        return this;
    }

    static int sum(byte[] b, int off, int len, int acc) {
        for (int i = 0; i + 1 < len; i += 2) {
            acc += ((b[off + i] & 0xff) << 8) | (b[off + i + 1] & 0xff);
        }
        if ((len & 1) == 1) {
            acc += (b[off + len - 1] & 0xff) << 8;
        }
        return acc;
    }

    static int fold(int acc) {
        while ((acc >>> 16) != 0) {
            acc = (acc & 0xffff) + (acc >>> 16);
        }
        return ~acc & 0xffff;
    }

    /** The most a reply's DNS message may be (the IP and UDP lengths are 16 bits). */
    public int maxPayload() {
        return 65535 - 8 - (v6 ? 0 : 20);
    }

    /**
     * The answer to this query: from its destination back to its source.
     * A message above {@link #maxPayload()} is refused, never wrapped into a
     * broken length (review 2, N-L-D7).
     */
    public byte[] reply(byte[] data) {
        if (data.length > maxPayload()) {
            throw new IllegalArgumentException("a DNS message too long for one UDP packet");
        }
        int ulen = 8 + data.length;
        int head = v6 ? 40 : 20;
        byte[] p = new byte[head + ulen];
        int pseudo;
        if (v6) {
            p[0] = 0x60;
            p[4] = (byte) (ulen >> 8);
            p[5] = (byte) ulen;
            p[6] = 17;
            p[7] = 64;
            System.arraycopy(dst, 0, p, 8, 16);
            System.arraycopy(src, 0, p, 24, 16);
            pseudo = sum(p, 8, 32, 0) + 17 + ulen;
        } else {
            p[0] = 0x45;
            p[2] = (byte) (p.length >> 8);
            p[3] = (byte) p.length;
            p[8] = 64;
            p[9] = 17;
            System.arraycopy(dst, 0, p, 12, 4);
            System.arraycopy(src, 0, p, 16, 4);
            int c = fold(sum(p, 0, 20, 0));
            p[10] = (byte) (c >> 8);
            p[11] = (byte) c;
            pseudo = sum(p, 12, 8, 0) + 17 + ulen;
        }
        p[head] = (byte) (dstPort >> 8);
        p[head + 1] = (byte) dstPort;
        p[head + 2] = (byte) (srcPort >> 8);
        p[head + 3] = (byte) srcPort;
        p[head + 4] = (byte) (ulen >> 8);
        p[head + 5] = (byte) ulen;
        System.arraycopy(data, 0, p, head + 8, data.length);
        int uc = fold(sum(p, head, ulen, pseudo));
        if (uc == 0) {
            uc = 0xffff;
        }
        p[head + 6] = (byte) (uc >> 8);
        p[head + 7] = (byte) uc;
        return p;
    }
}
