// The phone's half for tests/relay_java.rs: the companion's own RelayMux over a TCP
// socket in place of the sealed channel (frames with a 4-byte length).
import io.github.c0decave.axross.companion.protocol.Session;
import io.github.c0decave.axross.companion.relay.*;
import java.io.*;
import java.net.*;
import java.util.concurrent.*;

public class RelayPeer {
    static final class SockPipe implements Pipe {
        final Socket s;
        SockPipe(Socket s) { this.s = s; }
        public int read(byte[] b, int o, int l) throws IOException { return s.getInputStream().read(b, o, l); }
        public void write(byte[] b, int o, int l) throws IOException { s.getOutputStream().write(b, o, l); }
        public void shutdownOutput() throws IOException { s.shutdownOutput(); }
        public void setReadTimeout(int ms) throws IOException { s.setSoTimeout(ms); }
        // (the send side only, as LoopbackConnector does)
        public void limitBuffers(int bytes) throws IOException { s.setSendBufferSize(Math.max(bytes, 64 * 1024)); }
        public void close() { try { s.close(); } catch (IOException e) {} }
        public void abort() { try { s.setSoLinger(true, 0); s.close(); } catch (IOException e) {} }
    }

    public static void main(String[] a) throws Exception {
        String mode = a[0];
        int carrierPort = Integer.parseInt(a[1]);
        int adbdPort = Integer.parseInt(a[2]);
        int window = Integer.parseInt(a[3]);
        final Socket car = new Socket("127.0.0.1", carrierPort);
        car.setTcpNoDelay(true);
        final DataOutputStream out = new DataOutputStream(new BufferedOutputStream(car.getOutputStream()));
        final DataInputStream in = new DataInputStream(new BufferedInputStream(car.getInputStream()));
        RelayConfig cfg = new RelayConfig(10_000, window);
        final boolean phone = mode.equals("phone");
        Acceptor acc = phone ? new Acceptor() {
            public Accepted accept(int port) throws Refusal {
                try {
                    Socket s = new Socket("127.0.0.1", adbdPort);
                    s.setTcpNoDelay(true);
                    return new Accepted(new SockPipe(s), RelayFrame.FIRST_AUTH, false);
                } catch (IOException e) { throw new Refusal(3, "refused"); }
            }
        } : null;
        ExecutorService pool = Executors.newCachedThreadPool(r -> { Thread t = new Thread(r); t.setDaemon(true); return t; });
        final RelayMux[] mux = new RelayMux[1];
        RelayMux.Events ev = new RelayMux.Events() {
            public void streamOpened(int sid, int port) { System.err.println("opened " + sid); }
            public void streamClosed(int sid, int code, boolean byPeer) { System.err.println("closed " + sid + " " + code + (byPeer ? " peer" : "")); }
            public void closed(String r, String d) { System.err.println("session " + r + " " + d); System.err.flush(); try { car.close(); } catch (IOException e) {} }
        };
        mux[0] = new RelayMux(phone ? RelayMux.Role.PHONE : RelayMux.Role.COMPUTER, cfg, new RelayMux.Sink() {
            public void write(byte[] f) throws IOException {
                synchronized (out) { out.writeInt(f.length); out.write(f); out.flush(); }
            }
            public void close() { try { car.close(); } catch (IOException e) {} }
        }, acc, pool, () -> System.nanoTime() / 1_000_000L, ev, new Session.Log() {
            public void info(String l) { System.err.println("I " + l); }
            public void warn(String l) { System.err.println("W " + l); }
        });
        mux[0].start();
        ScheduledExecutorService timers = Executors.newSingleThreadScheduledExecutor(r -> { Thread t = new Thread(r); t.setDaemon(true); return t; });
        mux[0].schedule(timers);
        if (!phone) {
            final ServerSocket ss = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"));
            System.out.println("LISTEN " + ss.getLocalPort());
            System.out.flush();
            new Thread(() -> {
                try {
                    while (true) {
                        Socket s = ss.accept();
                        s.setTcpNoDelay(true);
                        try { mux[0].open(5555, new SockPipe(s)); } catch (RelayError e) { System.err.println("open failed " + e); s.close(); }
                    }
                } catch (IOException e) {}
            }).start();
        } else {
            System.out.println("READY"); System.out.flush();
        }
        new Thread(() -> {
            try (BufferedReader br = new BufferedReader(new InputStreamReader(System.in))) {
                String l;
                while ((l = br.readLine()) != null) {
                    if (l.startsWith("stop ")) { mux[0].shutdown(l.substring(5)); }
                }
            } catch (IOException e) {}
        }).start();
        try {
            while (true) {
                int n = in.readInt();
                byte[] f = new byte[n];
                in.readFully(f);
                mux[0].onFrame(f);
            }
        } catch (EOFException | SocketException e) {
            mux[0].onTransportEnd();
        } catch (RelayError e) {
            System.err.println("relay error " + e);
        }
        Thread.sleep(300);
        System.exit(0);
    }
}
