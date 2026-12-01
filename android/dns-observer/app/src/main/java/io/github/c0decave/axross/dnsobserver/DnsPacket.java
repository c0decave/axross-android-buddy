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

    /** Where the question ends (after its type and class), or -1. */
    static int questionEnd(byte[] b) {
        if (b == null || b.length < 12 || u16(b, 4) != 1) {
            return -1;
        }
        int[] next = new int[1];
        if (name(b, 12, next) == null || next[0] + 4 > b.length) {
            return -1;
        }
        return next[0] + 4;
    }

    /**
     * SERVFAIL for a query (its id, opcode, RD and question kept): what an
     * app gets when the network's resolver can't be reached, at once,
     * instead of nothing (buddy review 1, H5). Null for a message that is
     * not a query with one question.
     */
    public static byte[] servfail(byte[] query) {
        int end = questionEnd(query);
        if (end < 0 || (u16(query, 2) & 0x8000) != 0) {
            return null;
        }
        byte[] r = new byte[end];
        System.arraycopy(query, 0, r, 0, end);
        int flags = u16(query, 2);
        int out = 0x8000 | (flags & 0x7800) | (flags & 0x0100) | 0x0080 | 2;
        r[2] = (byte) (out >> 8);
        r[3] = (byte) out;
        // one question, no answer, authority or additional records
        r[4] = 0;
        r[5] = 1;
        for (int i = 6; i < 12; i++) {
            r[i] = 0;
        }
        return r;
    }

    /** Whether an answer was truncated (TC). */
    public static boolean truncated(byte[] answer) {
        return answer != null && answer.length >= 12 && (answer[2] & 0x02) != 0;
    }

    /**
     * Whether {@code answer} answers {@code query}: a response, the same id,
     * the same question (the name compared without case, as resolvers may
     * echo it in another case).
     */
    public static boolean answers(byte[] query, byte[] answer) {
        int qe = questionEnd(query);
        int ae = questionEnd(answer);
        if (qe < 0 || ae < 0 || qe != ae) {
            return false;
        }
        if (u16(query, 0) != u16(answer, 0) || (u16(answer, 2) & 0x8000) == 0) {
            return false;
        }
        // the name: ASCII letters without case (0x20 echoes), every other
        // byte - lengths, type, class - exactly (review 2, N-L-D6)
        int nameEnd = qe - 4;
        for (int i = 12; i < qe; i++) {
            int a = query[i] & 0xff;
            int b = answer[i] & 0xff;
            if (a == b) {
                continue;
            }
            if (i >= nameEnd || asciiLower(a) != asciiLower(b)) {
                return false;
            }
        }
        return true;
    }

    private static int asciiLower(int c) {
        return c >= 'A' && c <= 'Z' ? c + 32 : c;
    }

    /** Where the resource record at {@code at} ends, or -1. */
    private static int recordEnd(byte[] b, int at) {
        int[] next = new int[1];
        if (name(b, at, next) == null || next[0] + 10 > b.length) {
            return -1;
        }
        int end = next[0] + 10 + u16(b, next[0] + 8);
        return end <= b.length ? end : -1;
    }

    /**
     * An answer made to fit {@code size} bytes (review 2, N-L-D2): the
     * authority and additional records left out first - they are optional
     * (RFC 2181 9) - and TC cleared when every answer record still fits; if
     * the answer records themselves do not fit, as many as fit with TC set
     * (the app may then ask over TCP). Null when it is not an answer.
     */
    public static byte[] fit(byte[] answer, int size) {
        if (answer == null) {
            return null;
        }
        if (answer.length <= size) {
            return answer;
        }
        int qe = questionEnd(answer);
        if (qe < 0 || qe > size) {
            return null;
        }
        int an = u16(answer, 6);
        // the OPT record (EDNS, RFC 6891) is kept: a reply to an EDNS query
        // carries one, with the extended RCODE (review 3, J6)
        byte[] opt = opt(answer, qe);
        int room = size - (opt == null ? 0 : opt.length);
        int pos = qe;
        int kept = 0;
        int end = qe;
        for (int i = 0; i < an; i++) {
            int e = recordEnd(answer, pos);
            if (e < 0) {
                break;
            }
            if (e > room) {
                break;
            }
            kept++;
            end = e;
            pos = e;
        }
        int len = end + (opt == null ? 0 : opt.length);
        byte[] r = java.util.Arrays.copyOf(answer, len);
        if (opt != null) {
            System.arraycopy(opt, 0, r, end, opt.length);
        }
        boolean whole = kept == an;
        int flags = u16(answer, 2);
        flags = whole ? flags & ~0x0200 : flags | 0x0200;
        r[2] = (byte) (flags >> 8);
        r[3] = (byte) flags;
        r[6] = (byte) (kept >> 8);
        r[7] = (byte) kept;
        for (int i = 8; i < 12; i++) {
            r[i] = 0;
        }
        if (opt != null) {
            r[11] = 1;
        }
        return r;
    }

    /**
     * The answer's OPT record (type 41, in any section past the question),
     * its owner the root name, or null.
     */
    static byte[] opt(byte[] b, int qe) {
        int records = u16(b, 6) + u16(b, 8) + u16(b, 10);
        int pos = qe;
        int[] next = new int[1];
        for (int i = 0; i < records && i < 4096; i++) {
            int e = recordEnd(b, pos);
            if (e < 0 || name(b, pos, next) == null) {
                return null;
            }
            // (the root owner: one zero byte; never a compressed name)
            if (u16(b, next[0]) == 41 && next[0] == pos + 1 && b[pos] == 0) {
                return java.util.Arrays.copyOfRange(b, pos, e);
            }
            pos = e;
        }
        return null;
    }

    /** The UDP size the asking app takes (its EDNS0 OPT record), else 512. */
    public static int udpSize(byte[] query) {
        int pos = questionEnd(query);
        if (pos < 0) {
            return 512;
        }
        int records = u16(query, 6) + u16(query, 8) + u16(query, 10);
        int[] next = new int[1];
        for (int i = 0; i < records && i < 16; i++) {
            if (name(query, pos, next) == null || next[0] + 10 > query.length) {
                return 512;
            }
            int type = u16(query, next[0]);
            int cls = u16(query, next[0] + 2);
            int rdlen = u16(query, next[0] + 8);
            if (type == 41) {
                return Math.max(512, Math.min(cls, 65535));
            }
            pos = next[0] + 10 + rdlen;
        }
        return 512;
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
