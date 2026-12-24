# 0074. Where the tokens are kept: the system's own store for secrets, on each system

- Status: Accepted
- Date: 2026-12-24

## Context

The session saves its refresh token before it uses it (ADR 0073), in a `Vault`. So far there was only one that forgets everything when the app ends. ADR 0008 wants the tokens in the system's store for secrets and nowhere else, and meant to use the `keyring` crate for it. ADR 0021 came after it: the bindings are written in-house.

## Decision

`duydas_sys::keychain::Keychain` keeps one text of up to 2,560 bytes for a service and an account. That is what Windows takes at most, and a session needs less than 900. `duydas_client::keychain::Keychain` makes it the session's vault, as "Duydaş" and "session".

| System | Store | By |
|---|---|---|
| Windows | Credential Manager: a generic credential that stays on this machine | `CredReadW`, `CredWriteW`, `CredDeleteW` |
| macOS | The login keychain: a generic password | `SecItemCopyMatching`, `SecItemUpdate`, `SecItemAdd`, `SecItemDelete` |
| Linux | The desktop's [Secret Service](https://specifications.freedesktop.org/secret-service/), such as GNOME Keyring, KWallet or KeePassXC | the in-house D-Bus client (ADR 0040) |

**If there is no store, the session lives until the app ends.** The app says so, and never writes a token to a file instead. That is so on a Linux desktop without a Secret Service. The vault's error tells this from a store that is locked. Signing out is done all the same then, if nothing was ever kept. Otherwise the store may only be closed for now, as KeePassXC can be, and the app has to say that the entry is still in it.

**Empty text is no secret.** Saving it deletes the entry. The file-based keychain of macOS says that it took empty text, and keeps what was there before.

### macOS

- **The older kind of keychain, in a file.** Apple recommends the newer one, which takes only programs with an entitlement. A build without a developer's signature does not have it. This is to be looked at again when the app is signed.
- **An item is changed in its place**, and only made if there is none. Deleting goes on until there is none left, as there may be one in each keychain that is searched.
- **Whoever does not let the app change the item is not asked again**, as on Linux.

### Linux

- **Everything is in the default collection.** If there is none, reading finds nothing and nobody is asked anything. Saving has the service make one, for which it asks the user. If it is locked, the user is asked to open it also when there is nothing in it: what a search finds in a locked collection differs between services.
- **The user is asked by the service, not by the app**, and has two minutes for each question. Joining the bus and knowing the service has 25 seconds, and the work itself has 25 more, which begin anew after each question. If a connection that was kept is no good any more, there is a second try with a new one, but not after something took too long. The session's thread waits meanwhile, and the app goes on drawing.
- **Whoever says no is not asked again** by the same `Keychain`, which the session has until it ends. The same goes for a question that nobody answers. Otherwise every refresh would ask, which is four times an hour. Only signing out may ask once more, as that is what the user wants.
- **A question is never dismissed by the app.** GNOME Keyring up to version 50 ends with an error then, for all programs of the desktop, and later ones do if another program asks at the same time. So the service is not asked to open a store that the user did not want to open, and a connection with a question that nobody was shown is closed.
- **The connection to the service is kept.** KeePassXC remembers for each connection what the user allowed, unless they untick it there. With a new one for each save, it would ask twice for each refresh. If the service started anew meanwhile, there is a new connection.
- **An item that is there gets the new secret** by `SetSecret`. To create it anew in its place would also work, but KeePassXC answers every `CreateItem` with a prompt.
- **Only what the service itself says counts.** Any program on the bus can answer a call to someone else, or send a signal that looks like the user's answer. So the bus is asked first whose name the service has, and starts one if there is none. Everything goes to that one and has to come from there. The bus also says when it goes away, so that nobody waits for an answer that cannot come.
- **Whether the collection is open is asked, not believed.** Some services find nothing in one that is locked, and that would look like a user who never signed in.
- **Of several entries, the first gets the new secret and the others are deleted.** Two apps that start at the same time may make one each, and an old token that is used again ends the session. If the user does not let the service delete one, the session counts as not kept.
- **Secrets go over the bus as they are** (the algorithm `plain`). The specification has an encryption for the way, which its own text says is not against someone who listens or changes messages, but against copies in memory and in swap. Whoever can listen on the user's bus can also ask the service for the secret. It would need a key exchange of 1024 bits that nothing else here uses.

## Limits

- **Other programs of the same user may read the token.** On Windows and Linux, nothing keeps them from it once the store is open. macOS asks the user when another program wants it. The store protects against other users, and against whoever gets the disk, as far as the system encrypts it.
- **If the service has no default collection for now**, such as while a database is closed, that looks as if there were no entry.
- **KWallet writes to the disk up to five seconds later**, by its source. If the computer loses power in between, the next start may find a token that was used already, and the server ends the session.
- **The copies are wiped where this code has them.** Those in the system, in the service and in Core Foundation's objects are beyond its reach.
- **On macOS, a new version of an app without a developer's signature may count as another program**, so that the user is asked again. Not tried.
- **Two apps of the same user share the entry**, as ADR 0073 says of any vault.

## Alternatives considered

- **A file that only the user can read.** It would end up in backups and on synchronized drives as it is.
- **A file encrypted with a key of the system's** (DPAPI on Windows). It would have been one more format, and it protects no better than the Credential Manager.
- **libsecret on Linux.** It does the same over the same bus, and would be a library that has to be there.

## How it was tested

- **On every system's own store**, in CI: Windows, macOS on Apple silicon and Intel, and GNOME Keyring on Linux. Empty text, a secret of the full length, changing, deleting, and another entry beside it that stays.
- **17 tests on Linux on a real bus**, 16 of them with a service that the tests play: a store that is locked, one that is missing, items that are locked one by one or are there twice, a user who says no or nothing, a service that asks each time or once for each connection, one that starts anew or goes away while it asks, and one that only says that it opened the store or saved something. In all of them, someone else answers each call before the service does. The last one has no service at all.
- **Two independent reviews** found that KeePassXC would ask for each save, that signing out failed where there is no store and forgot an entry where the store was only closed, that a copy of the secret stayed in memory on Linux, that answers were believed from anyone, that a second entry could bring back an old token, that a locked store could look like an empty one, and that a correction in between could have brought down GNOME Keyring. All are corrected and have tests.

Not tried: KWallet and KeePassXC themselves. What is said of them here is from their sources.
