package io.github.c0decave.axross.dnsobserver;

/**
 * The IPv4/UDP packets on the TUN: a query's addresses and payload read, an
 * answer's packet made (addresses and ports swapped, checksums computed).
 * Plain Java, unit tested. Anything else (TCP, IPv6, fragments, options
 * that do not fit) is null: dropped.
 */
public final class IpUdp {
    public final byte[] src = new byte[4];
    public final byte[] dst = new byte[4];
    public int srcPort;
    public int dstPort;
    public byte[] payload;

    private IpUdp() {
    }

    public static IpUdp parse(byte[] p, int len) {
        if (len < 28 || (p[0] >> 4) != 4) {
            return null;
        }
        int ihl = (p[0] & 0x0f) * 4;
        int total = ((p[2] & 0xff) << 8) | (p[3] & 0xff);
        int frag = ((p[6] & 0x3f) << 8) | (p[7] & 0xff);
        if (ihl < 20 || total > len || total < ihl + 8 || p[9] != 17 || frag != 0) {
            return null;
        }
        IpUdp u = new IpUdp();
        System.arraycopy(p, 12, u.src, 0, 4);
        System.arraycopy(p, 16, u.dst, 0, 4);
        u.srcPort = ((p[ihl] & 0xff) << 8) | (p[ihl + 1] & 0xff);
        u.dstPort = ((p[ihl + 2] & 0xff) << 8) | (p[ihl + 3] & 0xff);
        int ulen = ((p[ihl + 4] & 0xff) << 8) | (p[ihl + 5] & 0xff);
        if (ulen < 8 || ihl + ulen > total) {
            return null;
        }
        u.payload = new byte[ulen - 8];
        System.arraycopy(p, ihl + 8, u.payload, 0, ulen - 8);
        return u;
    }

    private static int sum(byte[] b, int off, int len, int acc) {
        for (int i = 0; i + 1 < len; i += 2) {
            acc += ((b[off + i] & 0xff) << 8) | (b[off + i + 1] & 0xff);
        }
        if ((len & 1) == 1) {
            acc += (b[off + len - 1] & 0xff) << 8;
        }
        return acc;
    }

    private static int fold(int acc) {
        while ((acc >>> 16) != 0) {
            acc = (acc & 0xffff) + (acc >>> 16);
        }
        return ~acc & 0xffff;
    }

    /** The answer to this query: from its destination back to its source. */
    public byte[] reply(byte[] data) {
        int ulen = 8 + data.length;
        byte[] p = new byte[20 + ulen];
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
        p[20] = (byte) (dstPort >> 8);
        p[21] = (byte) dstPort;
        p[22] = (byte) (srcPort >> 8);
        p[23] = (byte) srcPort;
        p[24] = (byte) (ulen >> 8);
        p[25] = (byte) ulen;
        System.arraycopy(data, 0, p, 28, data.length);
        // the UDP checksum over the pseudo header
        int acc = sum(p, 12, 8, 0) + 17 + ulen;
        acc = sum(p, 20, ulen, acc);
        int uc = fold(acc);
        if (uc == 0) {
            uc = 0xffff;
        }
        p[26] = (byte) (uc >> 8);
        p[27] = (byte) uc;
        return p;
    }
}
