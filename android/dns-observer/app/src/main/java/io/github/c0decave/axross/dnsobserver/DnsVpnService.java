package io.github.c0decave.axross.dnsobserver;

import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.VpnService;
import android.os.ParcelFileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;

/**
 * The observer's VPN: one route, the virtual resolver (10.111.222.1/32),
 * set as the DNS server; every other packet keeps its normal way. Each
 * query is logged (memory only) and forwarded from the phone to the
 * underlying network's resolver through a protected socket; the answer is
 * written back into the TUN. SPEC.md.
 */
public final class DnsVpnService extends VpnService {
    static final String RESOLVER = "10.111.222.1";
    static final int RING = 2000;

    /** One logged query (no disk). */
    public static final class Query {
        public final long time;
        public final int uid;
        public final String qname;
        public final int qtype;
        public final int rcode;
        public final List<String> answers;

        Query(long time, int uid, String qname, int qtype, int rcode, List<String> answers) {
            this.time = time;
            this.uid = uid;
            this.qname = qname;
            this.qtype = qtype;
            this.rcode = rcode;
            this.answers = answers;
        }
    }

    private static final ArrayDeque<Query> LOG = new ArrayDeque<>();

    /** The newest queries (at most {@code limit}). */
    public static List<Query> recent(int limit) {
        synchronized (LOG) {
            List<Query> out = new ArrayList<>(LOG);
            return out.subList(Math.max(0, out.size() - limit), out.size());
        }
    }

    private ParcelFileDescriptor tun;
    private Thread loop;
    private volatile boolean running;

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (tun != null) {
            return START_NOT_STICKY;
        }
        try {
            tun = new Builder()
                    .setSession("axross DNS observer")
                    .addAddress("10.111.222.2", 32)
                    .addRoute(RESOLVER, 32)
                    .addDnsServer(RESOLVER)
                    .setBlocking(true)
                    .establish();
        } catch (RuntimeException e) {
            tun = null;
        }
        if (tun == null) {
            stopSelf();
            return START_NOT_STICKY;
        }
        running = true;
        loop = new Thread(this::run, "dns-observer");
        loop.start();
        return START_NOT_STICKY;
    }

    /** The underlying network's first IPv4 resolver. */
    private InetAddress upstream() {
        ConnectivityManager cm = getSystemService(ConnectivityManager.class);
        for (Network n : cm.getAllNetworks()) {
            LinkProperties lp = cm.getLinkProperties(n);
            if (lp == null || lp.getInterfaceName() != null && lp.getInterfaceName().startsWith("tun")) {
                continue;
            }
            for (InetAddress a : lp.getDnsServers()) {
                if (a instanceof Inet4Address) {
                    return a;
                }
            }
        }
        return null;
    }

    private void run() {
        byte[] buf = new byte[32767];
        try (FileInputStream in = new FileInputStream(tun.getFileDescriptor());
                FileOutputStream out = new FileOutputStream(tun.getFileDescriptor());
                DatagramSocket up = new DatagramSocket()) {
            protect(up);
            up.setSoTimeout(5000);
            while (running) {
                int n = in.read(buf);
                if (n <= 0) {
                    continue;
                }
                IpUdp q = IpUdp.parse(buf, n);
                if (q == null || q.dstPort != 53) {
                    continue; // (TCP, DoT, anything else: dropped)
                }
                DnsPacket query = DnsPacket.parse(q.payload);
                InetAddress server = upstream();
                if (query == null || server == null) {
                    continue;
                }
                up.send(new DatagramPacket(q.payload, q.payload.length, server, 53));
                DatagramPacket answer = new DatagramPacket(new byte[4096], 4096);
                try {
                    up.receive(answer);
                } catch (IOException timeout) {
                    continue;
                }
                byte[] data = java.util.Arrays.copyOf(answer.getData(), answer.getLength());
                DnsPacket a = DnsPacket.parse(data);
                if (a == null || a.id != query.id) {
                    continue;
                }
                synchronized (LOG) {
                    LOG.addLast(new Query(System.currentTimeMillis(), -1, query.qname, query.qtype, a.rcode, a.answers));
                    while (LOG.size() > RING) {
                        LOG.pollFirst();
                    }
                }
                out.write(q.reply(data));
            }
        } catch (IOException e) {
            // (the TUN closed)
        }
    }

    @Override
    public void onDestroy() {
        running = false;
        try {
            if (tun != null) {
                tun.close();
            }
        } catch (IOException e) {
            // (closed)
        }
        synchronized (LOG) {
            LOG.clear();
        }
        super.onDestroy();
    }
}
