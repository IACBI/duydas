# 0052. The ICE agent: a full controlling client and a lite SFU, with consent freshness

- Status: Accepted
- Date: 2026-12-17

## Context

A call's voice goes between each client and the server's SFU over UDP (ADR 0044). The client is usually behind a NAT, and has several addresses: IPv4 and IPv6, wired and wireless. ICE (RFC 8445) finds the pair of addresses on which the two can reach each other. Then it keeps checking that the peer still consents to receive (RFC 7675), so that a client that left, or an address that changed hands, gets no more voice.

The STUN messages these checks are made of are in place (ADR 0051). This change is the agent that sends, answers and acts on them. The DTLS handshake that keys SRTP (ADR 0050) comes next, over the pair the agent selects.

## Decision

`duydas_voice::ice`, sans-IO. An `Agent` takes STUN packets with the socket address they came in on and the address they came from, the peer's signalled credentials and candidates, and the time. It gives:

- packets to send, each with the local socket to send from;
- events: a path selected, ICE failed, consent lost;
- the time it next needs to be woken.

Sockets, clocks and signalling are the caller's.

### Roles

Duydaş's topology fixes them (RFC 8445 §6.1.1):

- **The SFU runs a lite agent.** It is on a public address, and so is controlled: it answers checks, and takes the pair the client nominates (§2.5, §7.3.2, §8.2).
- **Each client runs a full agent.** It controls: it checks pairs, nominates one, and keeps consent.

RFC 8445 §7.3.1.1 leaves it to each usage whether role conflicts are repaired, and Duydaş's does not repair them:

- A request whose role attribute claims the agent's own role is answered with 487, and the agent keeps its role.
- A 487 to the client's own check fails that pair.

Between a full agent and a lite one, a conflict can come only from a broken or hostile peer.

### Credentials and candidates

- **One stream.** Voice is one data stream, with one component: RTP and RTCP share a port (RFC 8445 §5.1.1.1), over UDP.
- **Own credentials.** `Credentials::generate` makes a username fragment of 8 characters and a password of 24, from the library's random generator: 48 and 144 bits, above RFC 8445 §5.3's 24 and 128.
- **The peer's credentials** must keep to RFC 8839's grammar: a fragment of 4 to 256 ICE characters and a password of 22 to 256. The two fragments and a colon must fit in USERNAME's 508 bytes. ICE characters need nothing from OpaqueString, so the password is the HMAC key as it is (ADR 0051).
- **Keeping the password secret.** The password is wiped when dropped, and never shown by `Debug`. A generated one is made in a buffer of its own, so no other buffer is left holding it.
- **Host candidates** are the addresses the caller gives, one per socket. Choosing them is the caller's. RFC 8445 §5.1.1.1 leaves out:
  - loopback, site-local and IPv4-compatible IPv6 addresses, and IPv4-mapped ones;
  - when privacy IPv6 addresses are used (RFC 7721), the trackable and link-local ones beside them.

  Each candidate gets:
  - **Priority:** by RFC 8445 §5.1.2.1's formula, with type preference 126.
  - **Local preference:** from 65535 down. IPv6 goes first, and an IPv4 one comes after every (N₄ + N₆) / N₄ IPv6 ones, so that each family is checked early. This is RFC 8421 §4's example: two IPv4 and six IPv6 put the first IPv4 one after four IPv6.
  - **Foundation:** one per IP address.
  - **On the SFU:** at most one host candidate per address family, as RFC 8445 §5.2 recommends.
- **Signalling all at once.** The peer's credentials and candidates are given together, once. Duydaş's signalling sends them all at once, so trickle ICE (RFC 8838) is not needed.
- **The peer's candidates** may be of any type. Each one must have:
  - an address and a port;
  - a priority from 1 to 2³¹ − 1;
  - a foundation of 1 to 32 ICE characters.

  Of two with the same address, the first counts.

### Checking (the full agent)

- **Pairs.** Each host candidate is paired with each remote candidate of its address family. An IPv6 link-local address is paired only with another (RFC 8445 §6.1.2.2).
- **Order.** Pairs are put in order of RFC 8445 §6.1.2.3's priority. Past a limit, configurable and 100 by default (§6.1.2.5), the lowest are dropped.
- **Frozen and waiting.** For each foundation, the best pair starts waiting and the rest frozen (§6.1.2.6). A success thaws the pairs of its foundation.
- **One check per Ta.** A new check goes out every Ta, 50 ms (§14.2). It goes to the best waiting pair. With none waiting, the best frozen pair of each foundation that has none waiting or in progress is thawed first (§6.1.4.2).
- **Retransmission.** A check is sent up to 7 times, at 0, 0.5, 1.5, 3.5, 7.5, 15.5 and 31.5 s. It is given up 16 RTOs after the last, at 39.5 s (RFC 8489 §6.2.1).
- **A fixed RTO of 500 ms.** RFC 8445 §14.3 suggests Ta × the number of pairs × (pairs waiting + in progress), never under 500 ms, and lets an agent choose otherwise. That formula grows with the square of the pairs. A laptop with three IPv4 and three IPv6 addresses, against the SFU's two, would take 1.8 s to send a check a second time and 142 s to give it up. A hundred pairs would take hours. Checks go one per Ta anyway, so 500 ms adds little load, and keeps failure at 39.5 s, inside the SFU's wait.
- **A response counts only if:**
  - it verifies under the peer's password;
  - it came from where the check went, to the socket it left from (§7.2.5.2.1);
  - it has an XOR-MAPPED-ADDRESS;
  - nothing in it must be understood that is not.

  Any other response fails the pair. An unverified response is dropped, and the check goes on (RFC 8489 §9.1.4).
- **A success** (§7.2.5.3) builds the valid pair. Behind a NAT, the address the SFU saw is a peer-reflexive candidate, priced at the PRIORITY the check carried. Data still goes from the checked pair's base. If the address the SFU saw is another of the client's hosts, the valid pair is that host's pair, at its own priority.
- **Nomination** (§8.1.1) is regular nomination. As local policy, the agent nominates the best valid pair once no better pair is still to be checked, or 500 ms after the first pair works, whichever comes first. The 500 ms is one RTO: time for the checks of better pairs, already sent, to answer. Without it, an IPv6 path that drops packets would hold the call for 39.5 s.
- **The nominated pair.** The nomination repeats, with USE-CANDIDATE, the check that found the valid pair, from the same socket (§8.1.1). When it succeeds, the valid pair is selected and checks still running are cancelled (§8.1.2). If it fails, ICE fails (§7.2.5.3.4). No other pair is nominated after it.
- **No aggressive nomination.** Both sides are RFC 8445 agents, so neither meets RFC 5245's aggressive nomination; the signalling is to say so with the `ice2` option (§10).
- **ICE fails** when every pair has failed and none worked.

### Answering (both agents)

Requests are answered as RFC 8489 §6.3 and §9.1.3 order:

1. A request without FINGERPRINT is dropped. ICE requires it (RFC 8445 §7.3).
2. Without MESSAGE-INTEGRITY or USERNAME, it gets 400.
3. If the USERNAME is not this agent's fragment followed by the peer's, it gets 401. Before the peer's is known, any peer fragment counts.
4. If the integrity fails under the agent's password, it gets 401. These 401s and the 400 above carry no MESSAGE-INTEGRITY, as the request could not be authenticated.
5. With an attribute that must be understood and is not, it gets 420, with UNKNOWN-ATTRIBUTES.
6. With the agent's own role, it gets 487.
7. Without a role or PRIORITY, it gets 400 (RFC 8445 §7.1).

What passes gets a success response, with XOR-MAPPED-ADDRESS, MESSAGE-INTEGRITY and FINGERPRINT.

- **No SOFTWARE.** Neither kind of response carries SOFTWARE. RFC 8489 §16.1.2 notes that naming the version helps an attacker who knows its holes.
- **Dropped without an answer:** indications (keepalives), responses to a lite agent, other methods, and packets to a socket that is not one of the agent's host candidates.
- **IPv4-mapped addresses**, as a dual-stack socket reports them, are taken as IPv4. Native IPv6 addresses are kept whole: a link-local one keeps the scope id that says which interface reaches it.

### The lite agent

- **Nomination.** The first check with USE-CANDIDATE selects its pair (RFC 8445 §7.3.2, §8.2), and that pair stands. A later nomination, even of a better pair, is answered and changes nothing. The client nominates once (§8.1.1), so a second nomination is a replay: STUN's integrity does not cover addresses, and one nomination seen on the wire could otherwise be sent again from any address, to move the call's voice there. Taking the best of several is only for RFC 5245's aggressive nomination, which neither side uses.
- **A silent client.** RFC 7675 §1 has lite agents keep no consent of their own. But the client sends a consent check every 4 to 6 s. So the lite agent takes 30 s without a check on its selected path as the client having gone, and stops. A check counts only once: the agent remembers the transaction ids of the last 64, 256 s or more of them, so a replayed check does not keep voice going to an address the client has left. A recording of more than 64 checks, replayed in a loop, would get past that; it can keep voice going only to the client's old address, as the path never moves. Catching it is the transport's, which sees the client's SRTCP, every few seconds and protected against replay (ADR 0050), and ends a session that sends none.
- **No nomination.** It gives up if no nomination comes within 40 s of its creation: a little longer than an unanswered check takes to fail. A client that starts late, or has a pair working only near the end, fails then too, as its nomination goes unanswered.
- **Revoking.** `revoke` ends the client's consent from the SFU's side, as when it drops the client, and gives the Disconnected event. The agent then sends nothing but a verified 403 to each of its client's checks that still comes, and the client stops at once (RFC 7675 §5.2), not 30 s later. Requests that are not its client's get nothing. Kept 6 s, the agent answers the client's next consent check; an agent that has already ended is not revived by it.

### Consent and keepalives

- **Consent checks.** On its selected path, the full agent sends a consent check every 5 s, times a random factor from 0.8 to 1.2, each sent once (RFC 7675 §5.1).
- **Consent lapses** 30 s after the last verified answer from that path. A verified 403 from it revokes it at once (RFC 7675 §5.2). An answer from anywhere else counts for nothing, and the check goes on waiting for the path's own.
- **Keepalives.** When the agent itself has sent nothing on the selected path for 15 s, a Binding indication goes, with FINGERPRINT and nothing else (RFC 8445 §11). The full agent's consent checks, every 4 to 6 s, make it unneeded on the client. The SFU sends one only when its client has gone quiet. The agent does not see RTP, so a keepalive may go beside media; it is 28 bytes every 15 s.
- **Late timers.** A packet is taken only after what was due before it, so if the caller's timer runs late, a packet that comes after consent has lapsed does not revive the path.
- **Final states.** Failure and lost consent are final:
  - nothing more is sent, not even what was queued, but a revoking agent's 403s;
  - RFC 7675 §5.1 has the same credentials never used on that path again;
  - an ICE restart is a new agent, with new credentials (RFC 8445 §9).

### Not here

- **Triggered checks and peer-reflexive remote candidates** (RFC 8445 §7.3.1.3, §7.3.1.4). They are the full agent's answer to its peer's checks, and a lite peer sends none. They come with the controlled full role, if calls ever go between two clients directly.
- **Gathering.** Finding the host's addresses, and watching them change, is the platform's, with the sockets.
- **Server-reflexive and relayed candidates**, from STUN and TURN servers, and ICE over TCP (RFC 6544). They come with TURN, in Phase 4 (the voice beta). The SFU's public address is reached directly until then.
- **Demultiplexing.** Telling STUN from DTLS and SRTP on the shared port by the first byte (RFC 7983) is the transport's, which ties the three together.
- **Pacing across agents.** RFC 8445 §14.2 has all of a host's agents together send no more than once every 5 ms. A client runs one full agent; a lite agent sends no checks.

## Tests

A simulated network carries the two agents' packets. It has a 20 ms delay each way, a NAT in front of the client's IPv4 address that lets back only what answers its own packets, random loss, and links that can be cut.

- **Connecting:**
  - directly, in 90 ms: a check, a round trip, the nomination at the next Ta, its round trip;
  - through the NAT, where the SFU's selected path ends at the NAT's address, and the valid pair is priced at the PRIORITY sent;
  - over IPv6 when it works, even when it answers later than IPv4, and over IPv4 when IPv6 drops everything, once IPv6 has had its 500 ms;
  - through 20% loss each way, with forty different seeds.
- **Timing:**
  - checks go one per Ta;
  - a pair of a foundation already in progress waits frozen until that one is done;
  - a success thaws its foundation ahead of lower pairs;
  - an unanswered check goes at 0, 0.5, 1.5, 3.5, 7.5, 15.5 and 31.5 s, and fails at 39.5 s, with four pairs as with one;
  - a lite agent never nominated gives up at 40 s.
- **Nomination:**
  - a refused or unanswered nomination fails ICE;
  - once a pair is selected, cancelled checks go no more;
  - the nomination repeats the check that found the valid pair, from its socket;
  - a lite agent keeps its first nomination: the same one again, a replay from another address or family, or a better one, is answered and moves nothing, with no new event.
- **Consent:**
  - checks go every 4 to 6 s for two minutes, and no keepalive is needed;
  - when the SFU's answers stop, consent lapses within 30 s of the last, and nothing more goes;
  - a 403 ends it at once;
  - verified answers from another address count for nothing: successes do not keep consent, and a 403 sent ahead of the SFU's own success neither ends it nor stops that success from counting;
  - a lite agent whose client goes silent sends one keepalive 15 s after its last answer, and stops 30 s after the last check;
  - a replayed check, or a check from another address, does not keep the lite agent listening;
  - a packet that comes after consent has lapsed, before the caller's timer has run, does not revive the path, on either side;
  - an SFU that revokes consent stops its client at the next consent check, and sends nothing but that 403: nothing to requests without integrity or under another password, and nothing from an agent that had already ended.
- **Requests:** every answer above, its code, and whether it carries integrity. It is checked against requests built by hand: without integrity, username or FINGERPRINT, with another fragment or password, with an attribute to understand, with the wrong role, without PRIORITY or a role. Also:
  - the peer's fragment is bound once known;
  - IPv4-mapped addresses are answered as IPv4;
  - link-local addresses on two interfaces stay two hosts, by their scope ids.
- **Responses:** dropped when under another password, for another transaction, to a socket that is not the agent's, or without FINGERPRINT. A pair fails on an answer from elsewhere or to another of its sockets, on an error or 487, without a mapped address, or with an attribute to understand.
- **Credentials and candidates:**
  - RFC 8839's limits on both sides;
  - unusable hosts and candidates are refused;
  - RFC 8445's priorities and RFC 8421's order;
  - pairs only within a family, and link-local only with link-local;
  - the pair limit, and duplicate candidates counted once.
- **Random changes.** 20,000 messages from a real exchange, changed at random, never panic, and the connection holds.

Each of these 66 deliberate breakages fails a test:

- **Priorities:**
  - the component term, the pair formula's tie bit, MIN and MAX swapped;
  - PRIORITY sent as the host's, in checks or in consent checks;
  - the RFC 8421 order off by one;
  - foundations by host rather than by IP;
  - a valid pair priced as the pair checked, or always as peer-reflexive.
- **Limits:**
  - two hosts of a family taken by a lite agent, duplicate hosts taken;
  - a remote priority of 0, a foundation of 33 characters or a fragment of 3 taken;
  - USERNAME's length not checked;
  - the pair limit not kept;
  - pairs across families, or link-local with global.
- **Checking:**
  - nothing frozen at first, a success that thaws nothing;
  - no pacing, an RTO of 400 ms;
  - six sends, a last wait of 8 RTOs, retransmissions that do not double.
- **Nomination:**
  - nominating at once, or only once no better pair is left;
  - nominating the worst valid pair, or on the valid pair rather than the pair checked;
  - a failed nomination ignored;
  - no USE-CANDIDATE written;
  - cancelled checks sent again.
- **Responses:** symmetry not checked, or on the remote address only; attributes to understand ignored.
- **Consent:**
  - checks every 3 s, consent for 31 s;
  - answers ignored, 403 ignored;
  - an answer from another address taken, or ending the check it answers;
  - a keepalive at 16 s, a lite agent waiting 41 s;
  - sending not noted.
- **The lite agent:**
  - moving on a later nomination;
  - not hearing checks, hearing them on any path, counting a replayed one, or remembering only the last;
  - once revoked, answering checks as before, or not at all, answering others with 400 or 401, or revived after it had ended.
- **Requests:**
  - either agent taking a role conflict;
  - PRIORITY not required;
  - the peer's fragment not bound, an empty one taken;
  - a 401 signed;
  - other sockets answered, FINGERPRINT not required;
  - mapped addresses not made IPv4, or scope ids dropped.
- **Elsewhere:**
  - a packet taken before a late timer's work;
  - queued packets sent after the end;
  - credentials from 5 bits a character.

## Consequences

- **Next:** the DTLS-SRTP handshake can be built on the path the agent selects, and then the transport that demultiplexes the three protocols on one socket.
- **The SFU's session table.** It serves many clients on one port, and finds each one's agent by the first part of USERNAME: its own fragment, unique per client. A request with a fragment it does not know is dropped there, before any agent answers it.
- **An SFU behind a NAT.** On a cloud host or behind a container's mapped port, the SFU's socket is bound to a private address, and clients must be given the public one. The caller then gives the agent the public address as its host, and maps it to the socket: packets in are passed with the public address as `local`, and packets out from it go from that socket.
- **Address changes.** A client whose address changes, such as a NAT rebinding or a move between networks, loses its path. It connects again with a new agent: ICE restart without restarting the call is future work.
- **Not verified:** ICE against another implementation over a real network. The simulated network pins RFC 8445's and RFC 7675's behaviour; a live peer waits for the transport.
