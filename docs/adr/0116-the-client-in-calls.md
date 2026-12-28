# 0116. The client in calls

- Status: Accepted
- Date: 2026-12-28

## Context

The server has calls (ADR 0115), and the client can run one between a machine's devices and a stand-in for the server (ADR 0056). What was missing is the way from one to the other: asking for a place over the gateway, starting the voice there, and coming back when something breaks. The app can then join a call with one method and show what it is told.

## Decision

`duydas_client::calls::Calls` keeps the user's place in a call. The app says `join`, `leave`, `set_muted` and `set_volume`, and is told the `State`: out of any call and why, on the way, or in. `Gateway::run` sends what `Calls` wants to say, and gives it the server's answers. Who else is in the calls comes from the gateway as `Update::InCall`.

It has a thread of its own, as opening the devices can take a while, and dropping a call waits until they are released. All that happens is put into one queue: the user's wishes, the server's answers, the news of the voice. So nothing is done twice at once, and the tests can play each order.

### Joining

1. A new identity is made for each attempt: ICE credentials and a certificate for DTLS. `JoinCall` has both halves that the server needs.
2. Only when the server has given a place are the devices opened. So nobody's microphone goes on for a call that they are not let into.
3. The user is in the call once the voice has a way to the server, and not before.

What the server says of its place is checked before a device is opened for it, and at most 8 addresses are tried. An address in the local network is one too, as many servers are there. The server is asked for one place at a time, and of each answer only the first counts, so that it cannot fill the memory while a device opens.

The client's voice comes as the source that the server gave (ADR 0114), and not as one of its own choice as before.

### Coming back

**A call that was there comes back by itself,** at once at first, and then after 1, 2, 4, 8 and 15 seconds each time that it fails, or later if the server says so. When the gateway's connection breaks, the voice goes on until the new connection has another place. Often the server does not know yet that the old connection is gone, and then nobody notices more than a short gap.

**It does not take the call away from another device.** Someone's laptop loses its network, and they go on with their phone. When the laptop is back, it would take the place of the phone (ADR 0115) and open its microphone where nobody is any more. So `JoinCall` has `since_ms`: how long ago the user said that they want to be in the call, or for a client that comes back, how long ago it asked for the place it had. If the user got into a call with another session since, or is on the way into one, the server refuses that with `ERROR_CODE_CALL_ELSEWHERE`, also when they have left there already. It remembers for five minutes with which session a user joined last, and longer while they are in the call. This holds as well for someone who presses join without a connection, gives up, and takes their phone.

**After two minutes it does not come back any more.** Whoever closes their laptop during a call and opens it the next day would otherwise be heard without knowing it. The time is taken from two clocks, and the one that says more counts, because one of them stands still on some systems while the machine sleeps. It is looked at before anything else, also before an answer that waited meanwhile.

**A call that breaks each time is given up too,** after 12 failures in a row. Only a call that lasted for 30 seconds ends such a row, and sets the waits back.

**The first attempt says what is wrong** instead of going on for two minutes: there is no way to the server over UDP, or the microphone is not allowed. Only if there is no connection yet, or the server says that the user is too fast, does it wait. Whoever was in the call and could not come back hears what was wrong last.

**A refusal is the end.** If the user may not be there any more, if they joined on another device, or if there is no place left, nothing is tried again. The same holds when `Gateway::run` ends.

### The microphone

**It is open only while the user is told that they are in the call, or on the way into it.** If the server ends a place, its voice ends at once, whether it had got there or not. A voice goes on without the gateway's connection only if the user was in the call already. An attempt that failed gives its place back.

### Muting

It counts at once on this machine. The server is told, so that the others see it, at most every 0.6 seconds and always of the last one. It closes the connection of whoever tells it of more than two a second (ADR 0115), and someone who holds a key to talk can be faster than that.

### A speaker whose first packets were lost

ADR 0050 left a gap: a listener who loses a speaker's first packets just as the sequence numbers start over would not hear them until they join anew. Now, if the first packet of an unknown source does not open, and its number is below 2^15, it is tried once more as if the numbers had started over. That costs a second check for forged packets of unknown sources, and none for all others.

## Alternatives

- **Opening the devices first,** while the server is asked. It would save up to some hundred milliseconds, but the microphone would be on before it is clear that there is a call.
- **Ending the call at once when the gateway's connection breaks.** Simpler, but each short break would be heard as silence for a second or more.
- **The app itself coming back.** Each app would have to know all of the above.
- **No limit in time,** as with messages, which are sent whenever the connection comes back. A message was written on purpose. A microphone that opens hours later was not.

## Limits

- **The app has no buttons for it yet.** That is the next step.
- **Without UDP there is no call.** The app can say so.
- **If the default device changes** during a call, the streams follow it as ADR 0043 says. If someone has chosen a device and takes it out, the call goes on without it, and only `Call::stats` says so (ADR 0056). The step with the choice of devices has to deal with that.
- **Real networks,** where addresses change and packets get lost, were not tried.
- **If the server restarts** while a user is in a call on their phone and their laptop is on its way back, it does not know any more which came last. The one that is there first stays.
- **A clock that is set forward by two minutes or more** ends the call, as that looks the same as sleep.
- **Whoever mutes themselves again and again while the network stands still** for more than about 12 seconds can lose the connection: what waited arrives at once, and is too much for the server's limit. The call then comes back as after any break.

## Testing

- **The place in a call** as a state machine, with voices that are only played and time that goes on when a test says so: joining and leaving, breaks of the connection and of the voice, the waits, two minutes with and without a clock that stands still, each refusal, what cannot be started, answers to attempts before, push-to-talk that is faster than the server allows, places that end before the voice gets there, news that waited while the machine slept.
- **The server's side of coming back** in its simulation, with a laptop and a phone.
- **The gateway** against a stand-in for the server: a place is asked for anew on each connection.
- **From end to end** against the real server with PostgreSQL 19: two users sign up, join, hear each other, see who is muted, come back by themselves after all connections were cut, and are out when they are taken out of the channel. The sound cards are played, and all else is real.
