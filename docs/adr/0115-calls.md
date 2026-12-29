# 0115. Calls: who is in one, and how they get there

- Status: Accepted
- Date: 2026-12-28

## Context

The server can pass voice on between those in a room (ADR 0114), but it has no socket for it, nobody can ask for a place, and nobody decides who may have one. This adds that part to the server. The client and the app follow.

## Decision

### What a call is

**Each channel can have one call.** It is there as long as someone is in it, and there is nothing to make or to delete. There are no channels only for voice. A community that wants one makes a channel for it, which then also has a place for links and notes. Whoever is in a channel sees who is in its call.

**A user has one place,** also with several devices. Joining on one ends the place on the other, which is told so. A client that comes back by itself does not do that (ADR 0116).

**A place ends with the WebSocket connection that asked for it.** So whoever is in a call can always be told that something about it has changed, and nobody stays in one unseen for longer than the 40 seconds that connecting may take. The price is that a call pauses when that connection breaks, although its voice might still get through. The client joins anew by itself.

### How a client gets there

It goes over the gateway (ADR 0070), which knows who the client is and what channels it reads:

1. The client sends `JoinCall` with the channel, its half of the ICE session and the hash of the certificate that it will use. It makes a number for each time it joins, which is in every answer, so that a late one about an earlier place is not taken for this one.
2. The gateway asks the database whether the user is in the channel and may join calls, and has the voice thread make a place.
3. The client gets `CallJoined` with the server's half, the addresses, and the source number that its voice has to have.
4. Once its handshake is done, everyone who reads the channel gets `CallState`.

If anything goes wrong, now or later, the client gets `CallEnded` with a code that says why, such as `CALL_LOST` if its voice has no way to the server any more.

**`CallState` says who is there, and not what changed.** Whoever missed one, because they were connecting or did not read, gets the next one, and nothing has to be put in order. With 25 people it has less than 2 KiB with usual names.

**Muting oneself** is told to the others by `SetMuted`. The client then sends no voice. The server does not check that.

### Who may

There are two permissions, which the schema of roles has had from the start (ADR 0086): `connect` to join calls and hear them, and `speak` to be heard. An upgrade gives both to `everyone` if that role may write, and to no other role. Voice of someone who may not speak is dropped by the server, whatever their client does.

**What is taken away ends within about five seconds,** as long as the database answers at once. While anybody is in a call, the gateway asks the database every five seconds what all of them may do, in one query. That also catches what a command of the operator changed, of which nobody tells the gateway. Whoever is taken out of a channel, is banned or signs out loses their place as soon as the gateway hears of it, as they lose the channel. If the database does not answer, those in calls stay, and nobody new gets in. What is taken away meanwhile ends once it answers again.

### One thread for voice

All voice runs in one thread of its own, beside the event loop. A long query or many clients that connect do not hold it up. The two send each other messages, and neither waits for the other. It reads what strangers send, and does so in Rust and Mbed TLS as the rest of the server does. A bug that makes it panic ends the whole server, since release builds do not unwind. systemd or Docker then starts it again, and all clients come back.

**One port for everyone,** so that the operator has one to open: 3478 in the guide, which is the usual one for this kind of traffic. If the settings name an address of each family, there is a socket for each. The one for IPv6 is told to leave IPv4 alone, which the standard library cannot do, so `duydas-sys` opens it on Linux and macOS. A socket is opened at the address itself if the machine has it, and on all addresses otherwise. On all of them, a machine with several would answer from the one that its routes prefer, and clients take answers only from the one they asked.

**The operator says at which address clients reach the server.** A server behind a router does not know it, and asking someone else's server for it is not what a self-hosted one should do. Without `DUYDAS_VOICE_ADDRESS` there are no calls, and `Ready` says so to the client.

### What one user can cost others

- **Joining:** five times at once, and then once in three seconds for each user. Each time costs a handshake of 3 to 4 ms, a place for 13 seconds, and a source of those whom ADR 0114 allows 1,024. One user who goes on and on uses those up in 50 minutes. The others then join anew, once.
- **Muting:** 20 times at once, and then twice a second. The connection of whoever goes beyond that is closed, as everyone in the channel is told each time.
- **In one call there can be 25 people,** which is what the budgets are for (ADR 0018), and 100 in all calls unless the operator says otherwise.

## Alternatives

- **Channels only for voice,** as other programs have them. Then the list of channels has two kinds, and a community has to make one before anyone can talk. A channel with a call needs neither.
- **A call that outlives the WebSocket connection** for some seconds. Voice would go on when only that connection breaks, but the server would have people in calls whom it cannot tell anything, and a client that comes back would have to find out whether its place is still there.
- **HTTPS for joining.** The place would need a second way to belong to a connection, and what the server says about it would still come over the gateway.
- **Finding out the public address with STUN.** It would take a server of someone else, and finds the wrong address behind some routers.

## Limits

- **There is no way to join without UDP yet.** Networks that block it are a later step of this phase. (Done: ADR 0120.)
- **Nobody can take another person out of a call only.** One can take `connect` from their role, or take them out of the channel.
- **Changing a user's name** is seen in a call within five seconds, as the names are read again with the permissions.
- **Whoever has worn out their keys, lost their address or was silent for 30 seconds** gets the same `CALL_LOST`. In each case the client has to join anew.
- **Voice is not measured on a real network.** A server with two hardware threads of a laptop passed on [one call of 25 people](../performance.md#baseline-a-call-with-25-people-2026-12-30) without loss, with no network in between. A rented small server was not tried.

## Testing

- **The gateway's simulation** (ADR 0070) now has calls too, with a voice thread that answers late, loses places and ends. Clients join, leave, mute themselves, change devices, lose permissions and vanish. After each round, everyone who reads a channel knows exactly who is in its call, and whoever is in one may be there. The tests play about 700 such games, and 48,000 more were played by hand.
- **The voice thread** with real sockets on one machine: people of both address families hear each other, whoever may not speak is not heard, and whoever vanishes, leaves or finds the call full is told so.
- **From end to end** with PostgreSQL 15 and 19: people join over the gateway and hear each other over UDP, and lose their places when their roles, channels or connections change.
- **75 defects** were put into the code on purpose, one at a time. The tests missed 11 of them at first. Nine are noticed now, one showed code that had no effect and is gone, and one changes nothing: without its own timer, the look at the permissions comes with the timers of the transports.
- **Two independent reviews** found 18 things, which were corrected. The most important ones: places of those who had just left counted, so that not everyone got back in after a break. A client that never finished its handshake kept a place for two minutes. On a machine with several addresses, voice did not connect. And whoever was taken out of a channel could stay in its call for some seconds in one case.
