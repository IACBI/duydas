# 0073. The client's session: a connection that can be stopped, and tokens that are saved before they are used

- Status: Accepted
- Date: 2026-12-24

## Context

The server has requests over HTTPS (ADR 0071), and the client's ends of HTTP and TLS exist without a socket (ADR 0063). What is missing is what the app calls: find a server, connect, sign in, stay signed in, and read channels and their history. The connection to the gateway comes after this and stands on the same parts.

ADR 0069 leaves the client one duty. A refresh token is used once, so a client that loses the answer, or crashes at the wrong moment, would be signed out if it did not remember what it asked.

## Decision

`duydas-client` has three layers: `address` and the connection, `server` for the requests, and `session` for a user who is signed in. All calls wait. They belong on a thread of the app's own, never on the one that draws.

### The address

- **`chat.example.org` means `https`.** `http` is only for a server on this machine, and that is checked twice: by the name when the address is read, and by the addresses that the name stands for before anything is sent.
- **An address is a name and maybe a port, and nothing else.** A path or a user before an `@` is refused, as is a number that systems read in different ways, such as `127.1`. The same address is always written the same way, so that the app can compare them.
- **A name with letters beyond ASCII has to be written with `xn--`.** The app does not have the tables for it yet.

### The connection

- **Addresses are tried side by side** (RFC 8305): IPv6 and IPv4 in turns, each 250 ms after the one before or as soon as that one fails. At most ten are tried, within 15 seconds. The handshake has 15 more.
- **One thread for a connection, which waits on the socket and on a wake.** `Interrupt::stop` ends every wait at once and for good, from any thread. The app needs that when it closes or the user changes the server. Finding a name and connecting cannot be ended by the system's means, so threads of their own do that, and nobody waits for them after a stop.
- **A server that takes nothing for 30 seconds** is given up, as in ADR 0063.

### Requests

- **A connection is kept for the next request.** Before that, it is looked at: if it was closed, or something came that nobody asked for, a new one is made.
- **Only what does no harm twice goes out twice by itself**: reading, signing out, and refreshing with the same number. That happens once, and only if a kept connection ended without a byte of an answer. Passwords always go over a new connection, and once.
- **`NoAnswer` is an error of its own.** It says that nobody knows whether the server did it, which is something else than not reaching it.
- **Only the server itself can say that a token does not hold.** A 401 counts if it has the server's own error in it. A proxy that asks for a password of its own must not sign the user out. 5xx from a proxy counts as `INTERNAL`, and anything else that is not Duydaş's says so: probably the address is wrong.
- **What comes is checked before it is used**: the order of the channels, and that a page of the history has only messages from before the place that was asked for. Otherwise a broken server could have the client page for ever.
- **An answer without content still says what it is.** An empty list of channels is a message of zero bytes. The server did not give the type then. It does now, as the client would otherwise have to take any empty page on the web for "no channels".

### The session

- **What a refresh needs is in the vault before the server is asked**: the token and the attempt's number. They are replaced only by the new token. A lost answer, a crash, or a stop in between ends in asking again with the same number, which gives the same tokens.
- **The access token is not saved.** After a start, the first request refreshes.
- **An access token is replaced a minute before it runs out**, or when the server says that it does not hold: computers sleep, and clocks stand still meanwhile. There are at most two refreshes for one request, as the first may give a token that has run out already.
- **Only the server ends a session**, by refusing the refresh. Then the vault is cleared. No other trouble signs out.
- **`Vault` is a trait** with three functions, for one thing of up to 2 KiB. The systems' stores for secrets come in the next step. `Memory` is for where there is none, and for tests.
- **If the vault cannot save, the app goes on**, and `is_kept` says so. The user has to sign in again after the next start. The other way would be not to refresh, and to sign out after 15 minutes because a store for secrets is locked.
- **Signing out clears the vault whatever the server says**, and tells if either did not work.
- **Passwords and tokens are overwritten** when they are no longer needed, as far as this code has them. The copies that the TLS layer and the system make are beyond its reach.

## Limits

- **Two apps with the same vault would end the session**, as both use the same token. The app has to make sure that it runs once for each user of the machine.
- **A proxy that has to be asked** keeps the app out (ADR 0063).
- **A stop is noticed within 50 ms while connecting**, as there is no socket to wait on yet. The threads that connect end by themselves within the 15 seconds, and one that asks for a name when the system gives up.
- **On Windows, a server on this machine that listens on IPv4 only** is reached by `localhost` a quarter of a second later, as the system does not say at once that nobody listens on IPv6.
- **A session that is over in the vault's copy only is noticed late.** If clearing fails after the server ended the session, the next start asks once more and is refused.

## Alternatives

- **The event loop of the server** (ADR 0058) for the client's connections. It is made for thousands of them and has no way to connect. One or two threads that wait are simpler, and a call is a function that returns.
- **The system's HTTP** (WinHTTP, `URLSession`, libcurl). Three different ones with their own rules for retries and redirects, and none that says whether a request was seen.
- **Saving the access token too.** It would save one request after a start, and put a second secret on the disk.
- **Refreshing on a timer.** A computer that sleeps misses it, so the way through a refusal is needed anyway.

## How it was tested

- **27 tests with a stand-in server** that also does what no server should: it closes without an answer, in the middle of one at each place, sends two for one request, claims to be a proxy, gives pages in the wrong order, or never says anything. On Windows and Linux.
- **3 tests against the real server and PostgreSQL 15 and 19 over TLS**: signing up, 250 messages page by page, a crash between new tokens and saving them, tokens that ran out, a new password that ends the other session, and a stop while the server is busy with a sign-in. They found that the server gave no type with an empty answer.
