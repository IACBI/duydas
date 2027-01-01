# Threat model (draft)

Status: **draft**, up to date with Phase 4 (voice beta). Each phase that touches security updates this document before it ships.

## Assets

Account credentials and sessions; message content; who-talks-to-whom metadata; voice audio; attachments; the update channel (it runs code on users' machines); release signing keys.

## Adversaries considered

1. Network attackers (passive and active) between clients and servers.
2. A malicious or compromised community member or moderator.
3. A stolen or shared device.
4. A compromised server or hosting provider (for E2EE content only).
5. A compromised dependency or CI pipeline.

## Protection matrix

The rows of Phase 5 are planned. The others are as they are today.

| Data | In transit | At rest on server | Server can read? |
|---|---|---|---|
| Community channel messages | TLS 1.3 (HTTPS/WSS) | Database encryption is the operator's job | **Yes**: moderation, search and large groups need it |
| Direct and group DMs (Phase 5) | TLS 1.3 + MLS | Ciphertext only | No, from the conversation's start boundary |
| Voice in community channels | DTLS-SRTP (hop-by-hop to the SFU) | Not stored | SFU can |
| Voice in DM calls (Phase 5) | DTLS-SRTP + SFrame | Not stored | No |
| Attachments | TLS 1.3 | Stored as uploaded | Yes (community), No (E2EE DMs) |
| Metadata (who, when, which channel) | TLS 1.3 | Stored | Yes. Minimised, but not hidden |
| Session tokens | TLS 1.3 | SHA-256 hashes only | Sees presented tokens to validate them; does not store them |
| What is stored, between the server and its database | TLS 1.3 if the operator turns it on (ADR 0064) | As above | Yes, except for ciphertext |

Without TLS, what goes to the database can be read on the way, so that is only for a database on the same machine or on a network that nobody else is on. The password is not sent in either case.

On the device, the last messages of each channel and those that were not sent yet are kept in an encrypted file. Its key is with the refresh token in the system's store for secrets, and goes with it when the session ends, so copies in backups cannot be read any more. Without such a store, nothing is written to the disk (ADR 0077).

## Controls

These are in place, except where it says that they are planned.

- Short-lived access tokens (15 min) and rotating refresh tokens with reuse detection; a live connection gets nothing new once the gateway is told that its session ended, and is gone within about 30 s (ADR 0070).
- The client sends nothing without TLS, except to a server on the same machine, and only the server's own refusal ends a session: a proxy in between cannot sign the user out (ADR 0073).
- The refresh token is only in the system's store for secrets, or in memory if there is none (ADR 0074). Other programs that the same user runs can get it there on Windows and Linux.
- Passwords hashed with Argon2id; concurrent verifications are capped to bound the memory password checks can use.
- Wrong passwords are limited for each name and each address, and wrong tokens, new users and requests for each address or session (ADR 0071). One address may have an eighth of the connections that the server takes, unless they come through a proxy, which has to limit them itself (ADR 0130). Larger networks of IPv6 have limits too, as one line can have many addresses (ADR 0132). When the server is nearly full, the oldest connections of those who are not signed in are closed for new ones, so many addresses cannot keep others out with idle connections either (ADR 0131). Against a real flood only what is in front of the server helps. Someone who keeps trying a name can keep its user from signing in anew, but not end their sessions.
- An account needs an invite unless the operator opens the server to everyone (ADR 0085). An invite is a code that anyone who sees it can use, for as many accounts and as long as the operator said. The database has only its hash.
- The server does not start without TLS on an address that others can reach, unless the operator says that a proxy is in front of it (ADR 0072). Whoever can reach it past that proxy can make up their address, and has no limits for it.
- Users can turn on codes from an authenticator app as a second step (ADR 0094). Wrong codes are counted in the database, and each code is taken once.
- Whoever has the database's password can do all that the operator's commands do (ADR 0072), and read all that is stored. That includes the secrets of authenticator apps.
- What a user may do is read from their roles in the transaction that does it (ADR 0086), so a role that was taken no longer counts. An administrator reads only the channels that they are in, and nobody can take themselves into another one (ADR 0087).
- In the app nobody can give anyone a role that allows as much as they may themselves, or take a role from someone who may do as much. Administrators can change and remove roles that are not for administrators. Only the operator decides who is one. What someone gave to others stays when their own role is taken, so the operator has to look at that too (ADR 0088).
- Nobody can delete a message of someone else who may do as much as they may. The text of a deleted message is overwritten in the database, but stays in backups and for a while in the files of the database and of the apps' encrypted caches (ADR 0091). Single words of it stay in the index of the search until that is made anew (ADR 0112).
- Whoever is banned loses their sessions, channels, roles and invites at once, and cannot sign in (ADR 0092). They can come back with another account if someone invites them or the server is open to everyone. What users do to others is in a record for administrators, which is kept for a year.
- Files are for whoever is in the channel of their message, and each piece is looked up anew (ADR 0106). The server does not know what is in them and never says so, and has browsers save them and not show them. It does not search them for viruses. Names cannot hide their ending with signs that turn the direction of writing.
- The app gets and decodes PNG files that are on the screen without being asked, always from the community's server and never from an address in a message (ADR 0110). The decoder is ours, without `unsafe`, and is told how much memory it may take. Whoever may send files can make everyone who looks at a channel get up to 16 MiB for each of them.
- Notices of new messages show names and text outside of the app unless the user chooses otherwise (ADR 0111). The system may keep them unencrypted, and on Linux other programs of the same user can read them.
- A search finds only messages in channels that the user is in at that moment, and what people look for is not written down (ADR 0112). It goes to the server as every message does. The time that it takes can tell that a word is common on the server, but not where or from whom.
- Whoever is in a channel sees who is in its call. The server gives each their own source number for voice and drops what comes as another one, so nobody can speak as somebody else (ADR 0114). Permissions to join and to speak are looked up again every five seconds (ADR 0115). Voice goes over UDP to an address that the server tells its clients, so others on the network can see who sends voice to it, and when. That port reads what anyone sends to it before it knows who they are, and a bug there that makes the server panic ends all of it until it is started again. Where UDP is blocked, the same encrypted packets go through a WebSocket (ADR 0120). A proxy that ends its TLS and only passes on what comes cannot listen. One that changes the messages about the call can, as it can read and change all others. The WebSocket opens only with a ticket that belongs to one place in one call and ends with it.
- The app opens the microphone only when the user joins a call or changes the devices of one that they are in. A call that comes back by itself does not go over to another device that the user has not chosen, except that whoever uses the system's default gets what is the default by then (ADR 0117).
- With push-to-talk the app has to know of a key while another program has the keyboard. It only ever asks about one key that writes nothing (on Wayland, about the one that the user gave it in the desktop's dialog), and only while the user is in a call or on the way into one. It has no hook and no other way to read what is typed, except that X11 answers with the state of all keys. If it knows that it cannot tell whether the key is held, nothing is sent. On Wayland the desktop may fail to say that the key came up, and then the others hear the user for up to a minute (ADR 0118). Other programs of the same user can press that key and so open the microphone, as they could open it themselves.
- How much files take is limited for each and for all together. One user who may send files can use up the latter, and then nobody can send any until some are deleted.
- An invite that a user made holds only as long as they may invite, and leads only into channels that they are still in (ADR 0087).
- A restored backup brings back old passwords, members, roles, sessions, invites, messages that were deleted since, users who were banned since, and authenticators and recovery codes as they were (ADR 0083). The operator has to take back again what was taken back since.
- No arbitrary URL fetching on the server until SSRF controls (egress allowlist, redirect limits, decode budgets) exist.
- Planned: updates are accepted only with signed metadata binding version, channel, platform, architecture, digest and size, with expiry and downgrade protection (see ADR 0010).
- No telemetry, and no crash reports. If there are any later, they are opt-in and shown to the user before sending.

## Open questions

- Device verification UX and recovery for MLS (Phase 5).
- Whether decrypted E2EE messages may persist in the local cache, and how that interacts with backups.
- Metadata minimisation for presence and typing indicators.
