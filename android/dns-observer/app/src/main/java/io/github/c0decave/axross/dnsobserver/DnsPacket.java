package io.github.c0decave.axross.dnsobserver;

import java.net.InetAddress;
import java.net.UnknownHostException;
import java.util.ArrayList;
import java.util.List;

/**
 * A DNS message, as much as the observer shows: the question (name and
 * type), the answer's code and its A/AAAA addresses. Plain Java (unit
 * tested on the JVM). Bounded: at most 128 labels a name, 64 compression
 * jumps, 32 answers; anything malformed is null, never an exception.
 */
public final class DnsPacket {
    public final int id;
    public final boolean response;
    public final int rcode;
    public final String qname;
    public final int qtype;
    public final List<String> answers;

    private DnsPacket(int id, boolean response, int rcode, String qname, int qtype, List<String> answers) {
        this.id = id;
        this.response = response;
        this.rcode = rcode;
        this.qname = qname;
        this.qtype = qtype;
        this.answers = answers;
    }

    private static int u16(byte[] b, int at) {
        return ((b[at] & 0xff) << 8) | (b[at + 1] & 0xff);
    }

    /** A name at {@code at}; out[0] gets the offset after it (in place). */
    static String name(byte[] b, int at, int[] out) {
        StringBuilder sb = new StringBuilder();
        int pos = at;
        int end = -1;
        int jumps = 0;
        int labels = 0;
        while (true) {
            if (pos >= b.length) {
                return null;
            }
            int len = b[pos] & 0xff;
            if (len == 0) {
                pos++;
                break;
            }
            if ((len & 0xc0) == 0xc0) {
                if (pos + 1 >= b.length || ++jumps > 64) {
                    return null;
                }
                if (end < 0) {
                    end = pos + 2;
                }
                pos = ((len & 0x3f) << 8) | (b[pos + 1] & 0xff);
                continue;
            }
            if ((len & 0xc0) != 0 || pos + 1 + len > b.length || ++labels > 128) {
                return null;
            }
            if (sb.length() > 0) {
                sb.append('.');
            }
            for (int i = 0; i < len; i++) {
                int c = b[pos + 1 + i] & 0xff;
                // (shown as text: anything not plain becomes '?')
                sb.append(c > 0x20 && c < 0x7f ? (char) c : '?');
            }
            pos += 1 + len;
            if (sb.length() > 255) {
                return null;
            }
        }
        out[0] = end >= 0 ? end : pos;
        return sb.toString();
    }

    /** The message, or null when it is not one. */
    public static DnsPacket parse(byte[] b) {
        if (b == null || b.length < 12) {
            return null;
        }
        int id = u16(b, 0);
        int flags = u16(b, 2);
        int qd = u16(b, 4);
        int an = u16(b, 6);
        if (qd != 1) {
            return null;
        }
        int[] next = new int[1];
        String qname = name(b, 12, next);
        if (qname == null || next[0] + 4 > b.length) {
            return null;
        }
        int qtype = u16(b, next[0]);
        int pos = next[0] + 4;
        List<String> answers = new ArrayList<>();
        for (int i = 0; i < an && i < 32; i++) {
            if (name(b, pos, next) == null || next[0] + 10 > b.length) {
                break;
            }
            int type = u16(b, next[0]);
            int rdlen = u16(b, next[0] + 8);
            int rd = next[0] + 10;
            if (rd + rdlen > b.length) {
                break;
            }
            if ((type == 1 && rdlen == 4) || (type == 28 && rdlen == 16)) {
                byte[] a = new byte[rdlen];
                System.arraycopy(b, rd, a, 0, rdlen);
                try {
                    answers.add(InetAddress.getByAddress(a).getHostAddress());
                } catch (UnknownHostException e) {
                    // (cannot happen for 4 or 16 bytes)
                }
            }
            pos = rd + rdlen;
        }
        return new DnsPacket(id, (flags & 0x8000) != 0, flags & 0xf, qname, qtype, answers);
    }
}
