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

**If there is no store, the session lives until the app ends.** The app says so, and never writes a token to a file instead. That is so on a Linux desktop without a Secret Service.

### macOS

- **The older kind of keychain, in a file.** Apple recommends the newer one, which takes only programs with an entitlement. A build without a developer's signature does not have it. This is to be looked at again when the app is signed.
- **An item is changed in its place**, and only made if there is none.

### Linux

- **Everything is in the default collection.** If there is none, reading finds nothing and nobody is asked anything. Saving has the service make one, for which it asks the user.
- **The user is asked by the service, not by the app**, and has two minutes for each question. All else has 25 seconds. The session's thread waits meanwhile, and the app goes on drawing.
- **Whoever says no is not asked again** until the next start. Otherwise every refresh would ask, which is four times an hour.
- **An item that is there gets the new secret** by `SetSecret`. To create it anew in its place would also work, but KeePassXC answers every `CreateItem` with a prompt.
- **An answer to a question counts only from the service itself.** Any program on the bus can send a signal that looks like one.
- **Secrets go over the bus as they are** (the algorithm `plain`). The specification has an encryption for the way, which its own text says is not against someone who listens or changes messages, but against copies in memory and in swap. Whoever can listen on the user's bus can also ask the service for the secret. It would need a key exchange of 1024 bits that nothing else here uses.

## Limits

- **Other programs of the same user may read the token.** On Windows and Linux, nothing keeps them from it once the store is open. macOS asks the user when another program wants it. The store protects against other users, and against whoever gets the disk, as far as the system encrypts it.
- **The copies are wiped where this code has them.** Those in the system, in the service and in Core Foundation's objects are beyond its reach.
- **On macOS, a new version of an app without a developer's signature may count as another program**, so that the user is asked again. Not tried.
- **Two apps of the same user share the entry**, as ADR 0073 says of any vault.

## Alternatives considered

- **A file that only the user can read.** It would end up in backups and on synchronized drives as it is.
- **A file encrypted with a key of the system's** (DPAPI on Windows). It would have been one more format, and it protects no better than the Credential Manager.
- **libsecret on Linux.** It does the same over the same bus, and would be a library that has to be there.

## How it was tested

- **On every system's own store**, in CI: Windows, macOS on Apple silicon and Intel, and GNOME Keyring on Linux. An empty secret, one of the full length, changing, deleting, and another entry beside it that stays.
- **Seven tests on Linux with a service that the tests play**, on a real bus: a store that is locked, one that is missing, a user who says no or nothing, a service that asks each time, a program that pretends to be the service, and no service at all.

Not tried: KWallet and KeePassXC themselves. That KWallet takes `plain`, and that KeePassXC prompts for new items, is from their sources.
