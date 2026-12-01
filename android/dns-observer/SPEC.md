# axross DNS observer (design and skeleton)

A separate Android app (decision D5): it shows axross-android-buddy the
DNS queries the phone makes. It is **not** part of the axross companion,
which keeps its "no network permission" guarantee. This folder is a design
and a skeleton: it is **not built by CI yet** and has not been compiled
(no JDK in the sandbox it was written in).

## What it does

- A `VpnService` whose VPN routes **only two addresses**: a virtual
  resolver, `10.111.222.1/32` and `fd00:a55:b0dd::1/128`, set as the VPN's
  DNS servers. Every other packet keeps the phone's normal route: the VPN
  is not a default route, it never sees, carries or blocks other traffic.
  The app itself is left out of its VPN (`addDisallowedApplication`), and
  the VPN is not metered (`setMetered(false)`) and names the default
  network as its underlying one (`setUnderlyingNetworks`).
- Each DNS query that arrives on the TUN (UDP over IPv4 or IPv6 to the
  virtual resolver, port 53) is parsed, logged into an in-memory ring
  (2,000 entries), and forwarded **from the phone** to the DNS servers of
  the phone's **default network** (followed with
  `registerDefaultNetworkCallback`; its `LinkProperties`, IPv4 and IPv6
  resolvers alike) over a socket of its own: a fresh random port, bound to
  that network (`Network.bindSocket`), connected to the resolver, and
  taking only an answer to this very question (id and question checked).
  Queries run side by side (16 at once). A truncated answer is fetched
  again over TCP. When the network uses Private DNS, the query goes over
  TLS: verified against the name in strict mode (never in the clear), and
  unauthenticated in opportunistic mode, exactly as Android does it there
  (cleartext only when TLS fails, as Android). Nothing is sent anywhere
  else.
- **Fail open (review 1, H5):** a query whose resolvers do not answer, or
  that hits any error, is answered SERVFAIL at once. Eight failures in a
  row over at least 5 s, no default network for 10 s, a revoked VPN or any
  end of the read loop close the TUN and stop the service: Android drops
  the VPN and its DNS setting, and the phone resolves as before.
- TCP to the virtual resolver (DNS over TCP, DoT on 853) is answered with a
  reset at once (no timeout for the app; Android's resolver then uses UDP;
  a truncated answer is fetched over TCP by the observer itself, so apps
  get whole answers up to their EDNS size). In strict Private DNS, the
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

- **Asked before Android's consent (review 2):** `VpnService.prepare()` revokes another app's
  VPN on its own, so `ConsentActivity` calls it only when no other app's VPN is active (a VPN
  whose owner uid is not ours) and the app's notification can be shown (Android 13+:
  `POST_NOTIFICATIONS`, asked when the switch is turned on). Otherwise the switch's screen
  shows why, and the service refuses the same way.
- "Stop" in the notification also turns the switch off: the computer can't start it again
  without the phone's user.
- Each run of the observer has its own TUN, workers and fail-open count; a worker of an earlier
  run never ends a later one. A query has 4 s in all (every resolver and retry); one that waited
  in the queue past that is answered SERVFAIL at once. Strict Private DNS goes to the named
  server's own addresses. An answer larger than the app's UDP size is made to fit: authority and
  additional records left out, TC cleared when every answer record fits.
- Off until the phone's user switches it on in the app (`MainActivity`;
  the switch ignores taps while another window covers it) and gives
  Android's VPN consent (`VpnService.prepare`, shown by `ConsentActivity`,
  which the shell opens after the buddy asked; without the switch it opens
  the switch's screen instead). The switch is consent on the phone, not a
  boundary against the computer: an ADB shell can tap it as a finger can.
- While it runs: Android's key icon and the app's ongoing foreground
  notification with **Stop**; switching it off stops it.
- It **never starts over another VPN** (Android allows one, and the other
  VPN's traffic would leave its tunnel): it refuses and says so.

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
| `IpTcp.java` | TCP to the resolver: the reset | written, unit test |
| `Relay.java` | one query to the default network's resolvers (own socket, checked answer, TCP for TC, TLS for Private DNS) | written, unit test (local servers) |
| `FailOpen.java` | when observing stops so the phone gets its DNS back | written, unit test |
| `DnsVpnService.java` | the VPN (two host routes), the read loop, a query per task, fail open, the notification | written |
| `ConsentActivity.java` | `VpnService.prepare`, DUMP-guarded, behind the switch | written |
| `MainActivity.java` | the phone-side switch | written |
| `ControlService.java` | the abstract socket, peer check, token handshake | outline (reuse the companion's `protocol` package) |
| IPv6 | the virtual resolver over IPv6, IPv6 resolvers | written, unit test |

None of the Java has been compiled or run yet (no JDK where it was
written): the unit tests are for CI to run first.
