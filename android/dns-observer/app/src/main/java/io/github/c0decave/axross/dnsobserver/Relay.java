package io.github.c0decave.axross.dnsobserver;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.util.List;
import javax.net.ssl.SNIHostName;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/**
 * One query forwarded to the resolver the phone would have used (buddy
 * review 1, H6/M15): over a socket of its own (a fresh random port, bound
 * to the phone's default network, connected to the resolver so only its
 * answers come in), checked to answer this very question; a truncated
 * answer fetched again over TCP; over TLS when the network uses Private DNS
 * (never cleartext in strict mode). Plain Java: the Android parts come in
 * through {@link Upstream}; unit tested against local servers.
 */
final class Relay {
    /** How long one resolver may take. */
    static final int TIMEOUT_MS = 2000;
    /** How long one query may take in all, every resolver and retry
     * together: the app is answered (SERVFAIL at worst) within it, and a
     * dead resolver is noticed in seconds (review 2, N-L-D4). */
    static final int QUERY_MS = 4000;
    /** The most resolvers asked for one query. */
    static final int MAX_SERVERS = 3;

    /** Where queries go: the phone's default network, as it is now. */
    interface Upstream {
        /** Its resolvers, in the network's order (IPv4 and IPv6). */
        List<InetAddress> servers();

        /** 53 (another port in tests). */
        int port();

        /** Puts a socket on the network (Network.bindSocket, VpnService.protect). */
        void bind(DatagramSocket s) throws IOException;

        void bind(Socket s) throws IOException;

        /** Non-null when the network speaks DNS over TLS to its resolvers. */
        SSLSocketFactory tls();

        /** Where TLS goes: in strict mode the named server's own
         * addresses (review 2, N-L-D1), else the network's resolvers. */
        List<InetAddress> tlsServers();

        /** The strict mode's name (verified), or null (opportunistic). */
        String tlsName();

        /** 853 (another port in tests). */
        int tlsPort();
    }

    private Relay() {
    }

    /** The answer to {@code query}, or null (the caller answers SERVFAIL). */
    static byte[] forward(Upstream up, byte[] query) {
        return forward(up, query, QUERY_MS);
    }

    /**
     * As {@link #forward(Upstream, byte[])}, within {@code leftMs} (what is
     * left of the query's QUERY_MS since it arrived - review 3, J4).
     */
    static byte[] forward(Upstream up, byte[] query, long leftMs) {
        long until = System.nanoTime() + Math.max(0, Math.min(QUERY_MS, leftMs)) * 1_000_000L;
        if (up.tls() != null) {
            List<InetAddress> tls = up.tlsServers();
            int n = tls == null ? 0 : Math.min(MAX_SERVERS, tls.size());
            for (int i = 0; i < n && left(until) > 0; i++) {
                try {
                    byte[] a = tcpQuery(up, tls.get(i), up.tlsPort(), query, true, until);
                    if (DnsPacket.answers(query, a)) {
                        return DnsPacket.fit(a, DnsPacket.udpSize(query));
                    }
                } catch (IOException | RuntimeException e) {
                    // the next one
                }
            }
            if (up.tlsName() != null) {
                // strict Private DNS: never in the clear
                return null;
            }
            // (opportunistic: as Android itself, cleartext when TLS fails)
        }
        List<InetAddress> servers = up.servers();
        if (servers == null || servers.isEmpty()) {
            return null;
        }
        int n = Math.min(MAX_SERVERS, servers.size());
        for (int i = 0; i < n && left(until) > 0; i++) {
            try {
                byte[] a = udpQuery(up, servers.get(i), query, until);
                if (a == null) {
                    continue;
                }
                if (DnsPacket.truncated(a) && left(until) > 0) {
                    try {
                        byte[] whole = tcpQuery(up, servers.get(i), up.port(), query, false, until);
                        if (DnsPacket.answers(query, whole)) {
                            // within the app's UDP size: its own TCP retry
                            // would meet the observer's reset (N-L-D2)
                            byte[] f = DnsPacket.fit(whole, DnsPacket.udpSize(query));
                            if (f != null) {
                                return f;
                            }
                        }
                    } catch (IOException | RuntimeException e) {
                        // the truncated one, then
                    }
                }
                return a;
            } catch (IOException | RuntimeException e) {
                // the next one
            }
        }
        return null;
    }

    /** Milliseconds left until {@code until} (nanoTime). */
    static int left(long until) {
        return (int) Math.max(0, (until - System.nanoTime()) / 1_000_000L);
    }

    static byte[] udpQuery(Upstream up, InetAddress server, byte[] query) throws IOException {
        return udpQuery(up, server, query, System.nanoTime() + TIMEOUT_MS * 1_000_000L);
    }

    /** UDP: a socket of its own, connected to the resolver. */
    static byte[] udpQuery(Upstream up, InetAddress server, byte[] query, long deadline)
            throws IOException {
        try (DatagramSocket s = new DatagramSocket()) {
            up.bind(s);
            s.connect(new InetSocketAddress(server, up.port()));
            s.send(new DatagramPacket(query, query.length));
            long until = Math.min(deadline, System.nanoTime() + TIMEOUT_MS * 1_000_000L);
            byte[] buf = new byte[65535];
            while (true) {
                long left = (until - System.nanoTime()) / 1_000_000L;
                if (left <= 0) {
                    return null;
                }
                s.setSoTimeout((int) Math.max(1, left));
                DatagramPacket p = new DatagramPacket(buf, buf.length);
                try {
                    s.receive(p);
                } catch (SocketTimeoutException e) {
                    return null;
                }
                // (the socket is connected; checked again all the same)
                if (!server.equals(p.getAddress()) || p.getPort() != up.port()) {
                    continue;
                }
                byte[] a = java.util.Arrays.copyOf(p.getData(), p.getLength());
                if (DnsPacket.answers(query, a)) {
                    return a;
                }
            }
        }
    }

    /** TCP (or TLS): a two-byte length, then the message. */
    static byte[] tcpQuery(Upstream up, InetAddress server, int port, byte[] query, boolean tls,
            long deadline) throws IOException {
        int ms = Math.max(1, Math.min(TIMEOUT_MS, left(deadline)));
        Socket raw = new Socket();
        Socket s = raw;
        try {
            up.bind(raw);
            raw.connect(new InetSocketAddress(server, port), ms);
            raw.setSoTimeout(ms);
            if (tls) {
                String name = up.tlsName();
                SSLSocket t = (SSLSocket) up.tls().createSocket(
                        raw, name != null ? name : server.getHostAddress(), port, true);
                if (name != null) {
                    SSLParameters p = t.getSSLParameters();
                    p.setEndpointIdentificationAlgorithm("HTTPS");
                    p.setServerNames(java.util.Collections.singletonList(new SNIHostName(name)));
                    t.setSSLParameters(p);
                }
                t.startHandshake();
                s = t;
            }
            OutputStream o = s.getOutputStream();
            byte[] framed = new byte[2 + query.length];
            framed[0] = (byte) (query.length >> 8);
            framed[1] = (byte) query.length;
            System.arraycopy(query, 0, framed, 2, query.length);
            o.write(framed);
            o.flush();
            DataInputStream in = new DataInputStream(s.getInputStream());
            int len = in.readUnsignedShort();
            byte[] a = new byte[len];
            in.readFully(a);
            return a;
        } finally {
            try {
                s.close();
            } catch (IOException e) {
                // (closed)
            }
            try {
                raw.close();
            } catch (IOException e) {
                // (closed)
            }
        }
    }
}
