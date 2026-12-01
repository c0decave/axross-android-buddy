# axross DNS observer (design and skeleton)

A separate Android app (decision D5): it shows axross-android-buddy the
DNS queries the phone makes. It is **not** part of the axross companion,
which keeps its "no network permission" guarantee. This folder is a design
and a skeleton: it is **not built by CI yet** and has not been compiled
(no JDK in the sandbox it was written in).

## What it does

- A `VpnService` whose VPN routes **only one address**: a virtual resolver,
  `10.111.222.1/32`, set as the VPN's DNS server. Every other packet keeps
  the phone's normal route: the VPN is not a default route, it never sees,
  carries or blocks other traffic.
- Each DNS query that arrives on the TUN (UDP to 10.111.222.1:53) is parsed,
  logged into an in-memory ring (2,000 entries), and forwarded **from the
  phone** to the underlying network's own DNS server (its `LinkProperties`)
  through a socket excluded from the VPN (`VpnService.protect`). The answer
  goes back into the TUN. Nothing is sent anywhere else.
- TCP to the virtual resolver (DNS over TCP, DoT on 853) is dropped: Android
  falls back to UDP in "automatic" Private DNS. In strict Private DNS, the
  queries go to the named DoT server and bypass the observer (shown in the
  buddy: its Network tab reads the Private DNS mode).
- axross-android-buddy reads the log over ADB only, through the abstract
  socket `axross-dns-observer`, with the companion's framing and handshake
  (protocol 2's sections 1-4): the peer uid check (2000/0), a token given by
  the shell at start (`am start-foreground-service ... --es token <hex>`,
  the service guarded by DUMP), the mutual HMAC proof.

## Permissions (exactly these)

| permission | why |
|---|---|
| `INTERNET` | forwarding the queries to the network's resolver (the only reason it is a separate app) |
| `ACCESS_NETWORK_STATE` | the underlying network's DNS servers (`LinkProperties`) |
| `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_SPECIAL_USE` | the visible service while it observes |
| `POST_NOTIFICATIONS` | its notification ("DNS observer on - Stop") |

No storage, no contacts, no SMS, no location. A manifest check (as the
companion's `check_manifest.py`) must hold this list exactly.

## Opt-in and visibility

- Off until the phone's user starts it: Android's VPN consent dialog
  (`VpnService.prepare`, shown by `ConsentActivity`, which the shell opens
  after the buddy asked) on top of the app's own switch.
- While it runs: Android's key icon and the app's ongoing notification with
  **Stop**.
- Starting it **replaces any other VPN** the user has (Android allows one):
  the buddy warns before, and the app refuses when another VPN is
  "always-on".

## Privacy

DNS names show which sites and services the phone's apps use. Therefore:

- the log is in memory only (phone and computer), never written to disk
  unless the user saves it from the buddy, and cleared when observing stops;
- nothing leaves the phone except through the authenticated ADB session;
- the forwarded query goes only to the resolver the phone would have used;
- blind spots are said in the UI: strict Private DNS, apps with their own
  DNS over HTTPS (browsers), hard-coded resolvers.

## Protocol (`axross-dns-observer`, version 1)

Frames, hello and auth as the companion's protocol 2. Methods after auth:

- `dns.start {}` → `{"state": "running"|"consent_needed"}` (with
  `consent_needed` the buddy runs `am start -n
  io.github.c0decave.axross.dnsobserver/.ConsentActivity`);
- `dns.stop {}` → `{}`;
- `dns.recent {limit: 1..2000}` → `{"queries": [Query...]}`, newest last.

Event `dns.query` to sessions that subscribed: `{time, uid, package,
qname, qtype, rcode, answers: [string]}`. `uid` from
`ConnectivityManager.getConnectionOwnerUid` (API 29+), else -1.

## Skeleton status

| file | what | state |
|---|---|---|
| `DnsPacket.java` | DNS message parsing (question, rcode, A/AAAA answers; compression pointers bounded) | written, unit test |
| `IpUdp.java` | IPv4/UDP headers of the TUN's packets, the answer's headers and checksums | written, unit test |
| `DnsVpnService.java` | the VPN (one /32 route), the read/forward/write loop, the ring | written |
| `ConsentActivity.java` | `VpnService.prepare`, DUMP-guarded | written |
| `ControlService.java` | the abstract socket, peer check, token handshake | outline (reuse the companion's `protocol` package) |
| IPv6 | the virtual resolver over IPv6 | not yet |
