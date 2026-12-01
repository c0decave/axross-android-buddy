package io.github.c0decave.axross.dnsobserver;

/**
 * TCP to the virtual resolver (DNS over TCP, DoT on 853): answered with a
 * reset, so the app's resolver gives up on it at once instead of waiting
 * for a timeout (RFC 9293, 3.10.7.1). The observer's own upstream query
 * uses TCP itself when an answer is truncated (see {@link Relay}). Plain
 * Java, unit tested; IPv4 and IPv6 (no extension headers).
 */
public final class IpTcp {
    static final int FIN = 0x01;
    static final int SYN = 0x02;
    static final int RST = 0x04;
    static final int ACK = 0x10;

    public final boolean v6;
    public final byte[] src;
    public final byte[] dst;
    public int srcPort;
    public int dstPort;
    public long seq;
    public long ack;
    public int flags;
    public int dataLen;

    private IpTcp(boolean v6) {
        this.v6 = v6;
        src = new byte[v6 ? 16 : 4];
        dst = new byte[v6 ? 16 : 4];
    }

    private static int u16(byte[] p, int at) {
        return ((p[at] & 0xff) << 8) | (p[at + 1] & 0xff);
    }

    private static long u32(byte[] p, int at) {
        return ((long) u16(p, at) << 16) | u16(p, at + 2);
    }

    public static IpTcp parse(byte[] p, int len) {
        if (p == null || len < 40 || len > p.length) {
            return null;
        }
        int version = (p[0] >> 4) & 0x0f;
        IpTcp t;
        int at;
        int end;
        if (version == 4) {
            int ihl = (p[0] & 0x0f) * 4;
            int total = u16(p, 2);
            if (ihl < 20 || total > len || p[9] != 6 || total < ihl + 20) {
                return null;
            }
            t = new IpTcp(false);
            System.arraycopy(p, 12, t.src, 0, 4);
            System.arraycopy(p, 16, t.dst, 0, 4);
            at = ihl;
            end = total;
        } else if (version == 6) {
            int plen = u16(p, 4);
            if (len < 60 || p[6] != 6 || 40 + plen > len || plen < 20) {
                return null;
            }
            t = new IpTcp(true);
            System.arraycopy(p, 8, t.src, 0, 16);
            System.arraycopy(p, 24, t.dst, 0, 16);
            at = 40;
            end = 40 + plen;
        } else {
            return null;
        }
        int off = ((p[at + 12] >> 4) & 0x0f) * 4;
        if (off < 20 || at + off > end) {
            return null;
        }
        t.srcPort = u16(p, at);
        t.dstPort = u16(p, at + 2);
        t.seq = u32(p, at + 4);
        t.ack = u32(p, at + 8);
        t.flags = p[at + 13] & 0x3f;
        t.dataLen = end - at - off;
        return t;
    }

    /** The reset for this segment, or null when it is a reset itself. */
    public byte[] reset() {
        if ((flags & RST) != 0) {
            return null;
        }
        long rseq;
        long rack;
        int rflags;
        if ((flags & ACK) != 0) {
            rseq = ack;
            rack = 0;
            rflags = RST;
        } else {
            rseq = 0;
            rack = (seq + dataLen + ((flags & SYN) != 0 ? 1 : 0) + ((flags & FIN) != 0 ? 1 : 0))
                    & 0xffffffffL;
            rflags = RST | ACK;
        }
        int head = v6 ? 40 : 20;
        byte[] p = new byte[head + 20];
        int pseudo;
        if (v6) {
            p[0] = 0x60;
            p[5] = 20;
            p[6] = 6;
            p[7] = 64;
            System.arraycopy(dst, 0, p, 8, 16);
            System.arraycopy(src, 0, p, 24, 16);
            pseudo = IpUdp.sum(p, 8, 32, 0) + 6 + 20;
        } else {
            p[0] = 0x45;
            p[3] = (byte) p.length;
            p[8] = 64;
            p[9] = 6;
            System.arraycopy(dst, 0, p, 12, 4);
            System.arraycopy(src, 0, p, 16, 4);
            int c = IpUdp.fold(IpUdp.sum(p, 0, 20, 0));
            p[10] = (byte) (c >> 8);
            p[11] = (byte) c;
            pseudo = IpUdp.sum(p, 12, 8, 0) + 6 + 20;
        }
        p[head] = (byte) (dstPort >> 8);
        p[head + 1] = (byte) dstPort;
        p[head + 2] = (byte) (srcPort >> 8);
        p[head + 3] = (byte) srcPort;
        for (int i = 0; i < 4; i++) {
            p[head + 4 + i] = (byte) (rseq >> (24 - 8 * i));
            p[head + 8 + i] = (byte) (rack >> (24 - 8 * i));
        }
        p[head + 12] = 5 << 4;
        p[head + 13] = (byte) rflags;
        int c = IpUdp.fold(IpUdp.sum(p, head, 20, pseudo));
        p[head + 16] = (byte) (c >> 8);
        p[head + 17] = (byte) c;
        return p;
    }
}
