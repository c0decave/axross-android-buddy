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

        /** The strict mode's name (verified), or null (opportunistic). */
        String tlsName();

        /** 853 (another port in tests). */
        int tlsPort();
    }

    private Relay() {
    }

    /** The answer to {@code query}, or null (the caller answers SERVFAIL). */
    static byte[] forward(Upstream up, byte[] query) {
        List<InetAddress> servers = up.servers();
        if (servers == null || servers.isEmpty()) {
            return null;
        }
        int n = Math.min(MAX_SERVERS, servers.size());
        if (up.tls() != null) {
            for (int i = 0; i < n; i++) {
                try {
                    byte[] a = tcpQuery(up, servers.get(i), up.tlsPort(), query, true);
                    if (DnsPacket.answers(query, a)) {
                        return a;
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
        for (int i = 0; i < n; i++) {
            try {
                byte[] a = udpQuery(up, servers.get(i), query);
                if (a == null) {
                    continue;
                }
                if (DnsPacket.truncated(a)) {
                    try {
                        byte[] whole = tcpQuery(up, servers.get(i), up.port(), query, false);
                        if (DnsPacket.answers(query, whole)
                                && whole.length <= DnsPacket.udpSize(query)) {
                            return whole;
                        }
                    } catch (IOException | RuntimeException e) {
                        // the truncated one, then: the app may retry
                    }
                }
                return a;
            } catch (IOException | RuntimeException e) {
                // the next one
            }
        }
        return null;
    }

    /** UDP: a socket of its own, connected to the resolver. */
    static byte[] udpQuery(Upstream up, InetAddress server, byte[] query) throws IOException {
        try (DatagramSocket s = new DatagramSocket()) {
            up.bind(s);
            s.connect(new InetSocketAddress(server, up.port()));
            s.send(new DatagramPacket(query, query.length));
            long until = System.nanoTime() + TIMEOUT_MS * 1_000_000L;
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
    static byte[] tcpQuery(Upstream up, InetAddress server, int port, byte[] query, boolean tls)
            throws IOException {
        Socket raw = new Socket();
        Socket s = raw;
        try {
            up.bind(raw);
            raw.connect(new InetSocketAddress(server, port), TIMEOUT_MS);
            raw.setSoTimeout(TIMEOUT_MS);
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
