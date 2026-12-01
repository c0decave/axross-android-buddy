package io.github.c0decave.axross.dnsobserver;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.VpnService;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.security.cert.X509Certificate;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/**
 * The observer's VPN: one IPv4 and one IPv6 address of a virtual resolver,
 * routed into the TUN and set as the DNS servers; every other packet keeps
 * its normal way. Each query is logged (memory only) and forwarded by
 * {@link Relay} to the resolver of the phone's default network, over a
 * socket bound to that network; the answer goes back into the TUN.
 *
 * Fail open (buddy review 1, H5): an error with one query answers that
 * query SERVFAIL; a lasting failure of the network's resolvers, no network
 * for a while, or any end of the read loop closes the TUN and stops the
 * service, so Android drops the VPN and its DNS setting. Off until the
 * phone's user switches it on (MainActivity) and gives Android's VPN
 * consent; visible while it runs (ongoing notification with Stop); never
 * started over another VPN; never makes the phone's network metered.
 * SPEC.md.
 */
public final class DnsVpnService extends VpnService {
    static final String RESOLVER = "10.111.222.1";
    static final String RESOLVER6 = "fd00:a55:b0dd::1";
    static final int RING = 2000;
    static final String ACTION_STOP = "io.github.c0decave.axross.dnsobserver.STOP";
    static final String PREFS = "observer";
    static final String ALLOWED = "allowed";
    private static final String CHANNEL = "observer";
    private static final int NOTE = 1;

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
    /** Why the observer last stopped by itself (shown by MainActivity). */
    static volatile String lastStop = "";

    /** The newest queries (at most {@code limit}). */
    public static List<Query> recent(int limit) {
        synchronized (LOG) {
            List<Query> out = new ArrayList<>(LOG);
            return out.subList(Math.max(0, out.size() - limit), out.size());
        }
    }

    /** The default network as last seen, and how to reach its resolvers. */
    private static final class Snapshot {
        final Network network;
        final List<InetAddress> servers;
        final boolean privateDns;
        final String privateDnsName;

        Snapshot(Network network, LinkProperties lp) {
            this.network = network;
            this.servers = new ArrayList<>(lp.getDnsServers());
            this.privateDns = lp.isPrivateDnsActive();
            this.privateDnsName = lp.getPrivateDnsServerName();
        }
    }

    private ParcelFileDescriptor tun;
    private FileOutputStream tunOut;
    private Thread loop;
    private volatile boolean running;
    private volatile Snapshot upstream;
    private ConnectivityManager cm;
    private ConnectivityManager.NetworkCallback callback;
    private ThreadPoolExecutor queries;
    private ScheduledExecutorService ticker;
    private final FailOpen failOpen = new FailOpen();

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            stopObserving("stopped on the phone");
            return START_NOT_STICKY;
        }
        if (tun != null) {
            return START_NOT_STICKY;
        }
        // (startForegroundService: in the foreground first, whatever follows)
        startForeground(NOTE, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        if (!getSharedPreferences(PREFS, MODE_PRIVATE).getBoolean(ALLOWED, false)) {
            stopObserving("switched off on the phone");
            return START_NOT_STICKY;
        }
        cm = getSystemService(ConnectivityManager.class);
        if (otherVpnActive()) {
            // (starting would silently replace it: its traffic would leave
            // its tunnel)
            stopObserving("another VPN is active: the observer does not replace it");
            return START_NOT_STICKY;
        }
        try {
            Builder b = new Builder()
                    .setSession("axross DNS observer")
                    .addAddress("10.111.222.2", 32)
                    .addAddress("fd00:a55:b0dd::2", 128)
                    .addRoute(RESOLVER, 32)
                    .addRoute(RESOLVER6, 128)
                    .addDnsServer(RESOLVER)
                    .addDnsServer(RESOLVER6)
                    .setBlocking(true)
                    // (the observer only relays DNS: the phone's network
                    // stays as metered or not as it is)
                    .setMetered(false);
            try {
                // this app's own sockets (the forwarded queries) use the
                // phone's default network, never this VPN
                b.addDisallowedApplication(getPackageName());
            } catch (PackageManager.NameNotFoundException e) {
                // (cannot happen for our own package)
            }
            tun = b.establish();
        } catch (RuntimeException e) {
            tun = null;
        }
        if (tun == null) {
            stopObserving("Android did not give the VPN");
            return START_NOT_STICKY;
        }
        tunOut = new FileOutputStream(tun.getFileDescriptor());
        // (16 queries at once, each on its own socket: one slow answer
        // never holds up the others)
        queries = new ThreadPoolExecutor(16, 16, 30, TimeUnit.SECONDS, new ArrayBlockingQueue<>(256));
        queries.allowCoreThreadTimeOut(true);
        ticker = Executors.newSingleThreadScheduledExecutor();
        ticker.scheduleWithFixedDelay(this::tick, 2, 2, TimeUnit.SECONDS);
        callback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onLinkPropertiesChanged(Network n, LinkProperties lp) {
                follow(n, lp);
            }

            @Override
            public void onLost(Network n) {
                Snapshot s = upstream;
                if (s != null && s.network.equals(n)) {
                    upstream = null;
                    setUnderlyingNetworks(null);
                }
            }
        };
        // (this app is not in its own VPN: its default network is the
        // phone's real one)
        cm.registerDefaultNetworkCallback(callback);
        running = true;
        loop = new Thread(this::run, "dns-observer");
        loop.start();
        return START_NOT_STICKY;
    }

    private boolean otherVpnActive() {
        for (Network n : cm.getAllNetworks()) {
            NetworkCapabilities c = cm.getNetworkCapabilities(n);
            if (c != null && c.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                return true;
            }
        }
        return false;
    }

    private void follow(Network n, LinkProperties lp) {
        NetworkCapabilities c = cm.getNetworkCapabilities(n);
        if (c != null && c.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
            return;
        }
        upstream = new Snapshot(n, lp);
        // (the VPN's traffic counts as the network's: its metering, its
        // icon)
        setUnderlyingNetworks(new Network[] {n});
    }

    private void tick() {
        if (running && failOpen.network(upstream != null, SystemClock.elapsedRealtime())) {
            stopObserving("no network to forward the queries to");
        }
    }

    private Relay.Upstream relayTo(final Snapshot s) {
        return new Relay.Upstream() {
            @Override
            public List<InetAddress> servers() {
                return s.servers;
            }

            @Override
            public int port() {
                return 53;
            }

            @Override
            public void bind(DatagramSocket sock) throws IOException {
                s.network.bindSocket(sock);
                protect(sock);
            }

            @Override
            public void bind(Socket sock) throws IOException {
                s.network.bindSocket(sock);
                protect(sock);
            }

            @Override
            public SSLSocketFactory tls() {
                if (!s.privateDns) {
                    return null;
                }
                return s.privateDnsName != null ? (SSLSocketFactory) SSLSocketFactory.getDefault()
                        : OPPORTUNISTIC;
            }

            @Override
            public String tlsName() {
                return s.privateDnsName;
            }

            @Override
            public int tlsPort() {
                return 853;
            }
        };
    }

    /**
     * Opportunistic Private DNS, exactly as Android does it: TLS to the
     * network's own resolver, its certificate not checked (there is no
     * name to check it against). Never weaker than what the phone did
     * without the observer; strict mode uses the default, verified one.
     */
    private static final SSLSocketFactory OPPORTUNISTIC = opportunistic();

    private static SSLSocketFactory opportunistic() {
        try {
            TrustManager[] any = {new X509TrustManager() {
                @Override
                public void checkClientTrusted(X509Certificate[] c, String a) {
                }

                @Override
                public void checkServerTrusted(X509Certificate[] c, String a) {
                    // opportunistic: encrypted, not authenticated (as Android)
                }

                @Override
                public X509Certificate[] getAcceptedIssuers() {
                    return new X509Certificate[0];
                }
            }};
            SSLContext ctx = SSLContext.getInstance("TLS");
            ctx.init(null, any, null);
            return ctx.getSocketFactory();
        } catch (Exception e) {
            return null;
        }
    }

    private void run() {
        byte[] buf = new byte[32767];
        String why = "the observer stopped";
        try (FileInputStream in = new FileInputStream(tun.getFileDescriptor())) {
            while (running) {
                int n = in.read(buf);
                if (n <= 0) {
                    continue;
                }
                try {
                    handle(Arrays.copyOf(buf, n));
                } catch (RuntimeException e) {
                    // one packet: never the loop
                }
            }
        } catch (IOException | RuntimeException e) {
            why = "the VPN's connection ended";
        } finally {
            // whatever ended the loop: the phone gets its own DNS back
            stopObserving(why);
        }
    }

    private void handle(byte[] p) {
        IpUdp q = IpUdp.parse(p, p.length);
        if (q != null) {
            if (q.dstPort != 53) {
                return;
            }
            try {
                queries.execute(() -> answer(q));
            } catch (RejectedExecutionException e) {
                // (too many at once: this one fails now, not later)
                byte[] f = DnsPacket.servfail(q.payload);
                if (f != null) {
                    write(q.reply(f));
                }
            }
            return;
        }
        IpTcp t = IpTcp.parse(p, p.length);
        if (t != null) {
            // DNS over TCP or TLS to the virtual resolver: refused at once
            byte[] r = t.reset();
            if (r != null) {
                write(r);
            }
        }
    }

    private void answer(IpUdp q) {
        DnsPacket query = DnsPacket.parse(q.payload);
        if (query == null || query.response) {
            return;
        }
        byte[] data = null;
        Snapshot s = upstream;
        try {
            if (s != null) {
                data = Relay.forward(relayTo(s), q.payload);
            }
        } catch (RuntimeException e) {
            data = null;
        }
        long now = SystemClock.elapsedRealtime();
        if (data == null) {
            data = DnsPacket.servfail(q.payload);
            if (failOpen.failed(now)) {
                if (data != null) {
                    write(q.reply(data));
                }
                stopObserving("the network's resolver does not answer");
                return;
            }
        } else {
            failOpen.ok();
        }
        if (data == null) {
            return;
        }
        DnsPacket a = DnsPacket.parse(data);
        if (a != null) {
            int uid = owner(q);
            synchronized (LOG) {
                LOG.addLast(new Query(System.currentTimeMillis(), uid, query.qname, query.qtype, a.rcode, a.answers));
                while (LOG.size() > RING) {
                    LOG.pollFirst();
                }
            }
        }
        write(q.reply(data));
    }

    /** The app that asked (API 29+), else -1. */
    private int owner(IpUdp q) {
        try {
            return cm.getConnectionOwnerUid(
                    17,
                    new InetSocketAddress(InetAddress.getByAddress(q.src), q.srcPort),
                    new InetSocketAddress(InetAddress.getByAddress(q.dst), q.dstPort));
        } catch (Exception e) {
            return -1;
        }
    }

    private void write(byte[] packet) {
        FileOutputStream out = tunOut;
        if (out == null) {
            return;
        }
        synchronized (this) {
            try {
                out.write(packet);
            } catch (IOException e) {
                // (the TUN is closing)
            }
        }
    }

    private Notification notification() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(
                CHANNEL, "DNS observer", NotificationManager.IMPORTANCE_LOW));
        PendingIntent stop = PendingIntent.getService(
                this, 0, new Intent(this, DnsVpnService.class).setAction(ACTION_STOP),
                PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle("DNS observer on")
                .setContentText("This phone's DNS queries are shown to the computer it is connected to (ADB)")
                .setOngoing(true)
                .addAction(new Notification.Action.Builder(null, "Stop", stop).build())
                .build();
    }

    /** Ends everything: the VPN (and its DNS setting) goes first. */
    private synchronized void stopObserving(String why) {
        boolean was = running || tun != null;
        running = false;
        if (was && why != null) {
            lastStop = why;
        }
        try {
            if (tun != null) {
                tun.close();
            }
        } catch (IOException e) {
            // (closed)
        }
        tun = null;
        tunOut = null;
        if (callback != null && cm != null) {
            try {
                cm.unregisterNetworkCallback(callback);
            } catch (RuntimeException e) {
                // (not registered)
            }
            callback = null;
        }
        if (queries != null) {
            queries.shutdownNow();
            queries = null;
        }
        if (ticker != null) {
            ticker.shutdownNow();
            ticker = null;
        }
        upstream = null;
        synchronized (LOG) {
            LOG.clear();
        }
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override
    public void onRevoke() {
        // (the user took the VPN away, or another VPN started)
        stopObserving("the VPN was revoked");
        super.onRevoke();
    }

    @Override
    public void onDestroy() {
        stopObserving(null);
        super.onDestroy();
    }
}
