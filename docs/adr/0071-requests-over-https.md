# 0071. Requests over HTTPS: Protobuf bodies, steps beside the event loop, and limits

- Status: Accepted
- Date: 2026-12-22

## Context

The gateway (ADR 0070) lets in whoever has an access token, but nobody can get one yet. Signing up and in, refreshing, signing out and changing the password (ADR 0069) need requests that come before the WebSocket. A client also needs the names of its channels, and their history after a `Resync`. ADR 0004 says that these go over HTTPS.

These are the only requests that strangers can make, and some of them are expensive: a password costs 19 MiB of memory and tens of milliseconds, by design. So this part also has to limit who may try what, and how often. ADR 0069 and ADR 0070 left that open.

## Decision

### What there is

| Request | Body | Answer |
|---|---|---|
| `POST /v1/accounts` | `SignUp` | `Tokens` |
| `POST /v1/sessions` | `SignIn` | `Tokens` |
| `POST /v1/sessions/refresh` | `Refresh` | `Tokens` |
| `DELETE /v1/sessions/current` | | 204 |
| `POST /v1/password` | `ChangePassword` | `Tokens` |
| `GET /v1/channels` | | `Channels` |
| `GET /v1/channels/{id}/messages?before=…&limit=…` | | `Messages` |

Since 2026-12-26 there are also the requests of [ADR 0087](0087-running-the-server-from-the-app.md).

- **The bodies are Protobuf**, as on the WebSocket, with the type `application/x-protobuf`, also when they are empty, as a list without anything in it is. The schema is `proto/duydas/v1/requests.proto`. An error has the same `Error` as there, with a stable code that the client puts into the user's language.
- **The last four need an access token** as `Authorization: Bearer`. 401 means that a token does not hold, or that the name or the password is wrong at sign-in. A wrong old password is 403, so that the client does not throw its good token away.
- **A page of the history has at most 100 messages and 256 KiB of text**, and says whether there are older ones.
- **Nobody may sign up unless the operator allows it.** `Rules::sign_up` is off by default. (Since 2026-12-26 whoever has an invite may, see [ADR 0085](0085-invites.md).)
- **Tokens and passwords are never in a path or a query**, where proxies would write them into their logs. All answers to what these paths ask have `Cache-Control: no-store`.
- **Pages of other sites cannot ask for anything.** A `POST` needs the type above, and a token is needed as a field, never as a cookie. A browser asks for permission before it sends either for another site, and the server does not give it.

### How a request is done

A request is a chain of steps, each done by the database's threads or by those for passwords. After each step the event loop hears what follows, and hands out the next one. It never waits itself. Signing in is three steps, for example: read what is stored, check the password, begin the session.

- **Each step tells the event loop once**, whatever becomes of it: a guard goes with it and says that it failed if it is dropped, such as by a full queue or a panic. The client gets 503 with `Retry-After` then.
- **At most 4 requests are with the database at once**, beside the gateway's 14 jobs, and 1,000 wait. An address has at most 100 requests under way, so none can take all of these places. The server's program is to open at least 18 connections, so that neither waits for the other.
- **If the client goes away, no session begins for it.** Nobody would have its tokens. So the event loop reads from a connection while its request is done, which is how it notices. A client that only closes its side counts as gone too. If its request begins no session, it still gets the answer, but not those to requests that it sent after that one. What the database has begun with is still done.
- **A user and their first session are made together**, or neither is.
- **If more than 16 KiB wait for a client, it has a minute to take them.** Until then its connection counts like a request under way, and its next request waits. Otherwise slow readers could have the server keep any number of answers. The event loop tells when the system took everything (`Service::sent`), so whoever reads at once has no disadvantage.
- **When sessions end, their live connections end too.** The answer to a request says which ones, and the gateway hears it before the client does. If the database broke off a change, nobody knows whether sessions ended. The gateway then looks again whether they still hold.
- **If a password changes between its check and the new session**, the client gets 503 and tries again.

### Limits

Each is a number at once, and then one more in each time. What the server fails to do does not count, except as a request with an access token. What a client asked for and did not wait for does.

| What | For each | At once | Then one in |
|---|---|---|---|
| Passwords at sign-in, but not right ones | name, whether there is such a user or not | 10 | 1 minute |
| The same | address | 30 | 5 seconds |
| Right passwords, after which they count like wrong ones | user | 30 | 10 seconds |
| New users | address | 10 | 1 minute |
| Old passwords, but not right ones | session | 5 | 1 minute |
| Tokens that do not hold, or are still being looked at | address | 100 | 1 second |
| Refreshes | session | 10 | 30 seconds |
| Requests with an access token | session | 100 | 50 ms |
| `Renew` on the gateway | session | 5 | 30 seconds |

- **An address is an IPv4 address or the first 64 bits of an IPv6 address.** Whoever has one address of such a network has them all.
- **Behind a proxy, the address is the last one in `X-Forwarded-For`**, which the proxy added itself. That is only read if the operator says that there is a proxy (`Rules::behind_proxy`). Otherwise clients could make up where they are. If the field is missing or makes no sense, the proxy's own address counts.
- **Memory has a limit.** Each limit remembers at most 100,000 of its addresses, names or sessions. If more come, those are forgotten that did the least. So nobody becomes free again by bringing many others.
- **Someone who is told to wait** gets 429 with `Retry-After`. Nothing is looked up or hashed for them, except that a right password has to be checked before it is known to be one.

### Looked at and not taken

- **JSON.** It would be easier to try by hand, but would need a second set of types and a parser that strangers can reach.
- **Locking a name after some wrong passwords.** Then anyone could lock out anyone for good. With these limits, someone who tries all the time still slows down others who sign in with that name; see below.
- **A retry within the server** when the password changed meanwhile. It would have to keep the password for longer, for something that happens hardly ever.

## Limits of this

- **Whoever keeps trying passwords for a name can keep its user from signing in**, as they use up what the name may try. Sessions that go on are not affected. A way out would be to let devices in that signed in before.
- **NIST SP 800-63B-4 asks for at most 100 wrong passwords in a row for an account.** Here it is a rate, about 1,450 a day. With at least 15 characters that finds only passwords that are known already. There is no list of those yet.
- **Many clients behind one address share its limits.** Right passwords and good tokens do not count for the address, but 100 wrong tokens at once from one network make all its clients wait, also for the gateway. So do 100 requests under way. If more than 100 clients of one network connect in the same moment, some are told to come again after a second.
- **Whoever has many addresses gets past the limits for addresses**, such as someone with a /48 of IPv6, who has 65,536 networks. What is left then are the limits for names, the 1,000 places in the queue, and the number of threads for passwords.
- **The list of channels has no pages.** It is as long as the number of channels that a user is in. The app makes no more once there are 1,000 ([ADR 0087](0087-running-the-server-from-the-app.md)).
- **With two proxies in a row, the outer one counts as the client.**
- **If a proxy's field cannot be read, all clients are one address.** The program tells the operator (ADR 0072).
- **What the system took for a client may still be in its buffers.** So the server's own memory is limited by this, and the system's by its settings for each connection.
- **The limits are in memory** and begin anew when the server starts.
- **Whether a name is taken can be found out by signing up**, if that is allowed.
- **If the database breaks off just as a user is made**, the client gets 503, and perhaps 409 when it tries again. It can sign in then.
- **To sign out, the access token has to hold.** A client whose token ran out refreshes first.
- **Copies of passwords and tokens** can stay in the memory of the TLS and HTTP layers for a while, and so can those of a body that makes no sense. Otherwise the body, the password in it and the tokens in the answer are wiped.

## How it was tested

- **19 tests with real sockets** against PostgreSQL 15 and 19, one of them also with TLS. Among them: a client that leaves while it signs in, a commit that ends a session without the server hearing of it, a hundred clients that do not take their answers, and many from one address that do. A twentieth takes more than a minute and is run by hand: a hundred clients that read slowly all the time are gone after a minute.
- **Tests of single cases** for each limit, the paths, where a client is, and what is given back.
- **Two independent reviews.** The first found no way around the passwords and tokens, but that anyone with a session could keep the queue full by refreshing, and that slow readers could hold much memory. The second found that the corrections refused honest clients of a busy address, and that answers a little shorter got past the limit for slow readers. All of it is corrected and has tests, or is listed above.
- **95 defects** were put into the final code on purpose, one at a time, and the tests found 92. Some of those were only found after tests were added for them in earlier rounds. One of the others changes nothing, as that case cannot come up. Without the second, a request is looked at although the answer before still waits, which the limit of a connection's output bounds. Without the third, a client that closes its side has 10 seconds rather than a minute for the end of its answer.
- **Not tried yet**: a real reverse proxy, and how many requests a second the server answers. Both need the program.

## Consequences

- A client can sign up and in, stay signed in, load its channels and their history, and go live on the gateway.
- The program has to give the pool at least 18 connections, and tell the server whether it is behind a proxy.
- The queue for passwords has to be clearly longer than 100, or one address can fill it.
