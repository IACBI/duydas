# 0062. The system's trust: Windows and macOS judge a server, Linux gives its authorities

- Status: Accepted
- Date: 2026-12-22

## Context

A client that connects over TLS has to know which authorities to trust. Until now it was given them (ADR 0061), and nobody gives any yet. Those who host a server at home or in a company may also have an authority of their own, which they add to each machine once and expect every program to know.

## Decision

`ClientConfig::system()` trusts whom the operating system trusts. `ClientConfig::new` with given authorities stays as it was.

| | |
|---|---|
| Windows | CryptoAPI judges the certificates: `CertGetCertificateChain`, then `CertVerifyCertificateChainPolicy` with the policy for TLS |
| macOS | The Security framework judges them: `SecTrustEvaluateWithError` with the policy for TLS |
| Linux | The distribution's file with authorities is read, and `tls.c` checks as in ADR 0061 |

**On Windows and macOS, reading the list of authorities would not be enough.** The store that a program can list has few of them at first on Windows. It adds the others when a certificate asks for one, from a copy of its own or from the network. Both systems can distrust an authority from a certain date on, or for some purposes only, and both know of certificates that were revoked. A list says nothing of that.

**On Linux there is no such judge**, but nearly every distribution keeps one file with the authorities for TLS. The first of these that can be read is taken, the list being that of Go's `crypto/x509`:

- `/etc/ssl/certs/ca-certificates.crt`
- `/etc/pki/tls/certs/ca-bundle.crt`
- `/etc/ssl/ca-bundle.pem`
- `/etc/pki/tls/cacert.pem`
- `/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem`
- `/etc/ssl/cert.pem`

If the environment variable `SSL_CERT_FILE` names a file, only that one counts. OpenSSL knows the variable too, but goes on looking in its folder of certificates, which is not looked at here. The file is read once, when the configuration is made.

### What stays with `tls.c`

The system is asked in the handshake, once the library has gone through the certificates. The library finds no authority then, and what it says of the certificates in between does not count: the system may take another way to an authority. The server's own certificate has to pass both. `tls.c` still checks its dates, its key, that of the certificate it is signed with if the server sends it, that it is for servers, and that it is for the host. So an error in what we ask the system cannot let in a certificate for another host.

**An address** instead of a name is checked by `tls.c` alone, and the system is given no name. Neither Microsoft's documentation nor Apple's says whether an address may be given there.

**The time** is the one that the caller gives, for the system too. Windows uses the present for its lists of authorities, and for whether a list of revoked certificates is current.

**Weak certificates.** ADR 0061 takes no SHA-1 and no RSA below 2048 bits. Windows by itself does take them for an authority that the user added, so it is asked to require strong signatures of all but the root. macOS refuses them by its own rules.

### Nobody untrusted chooses where the client connects

Certificates name addresses: where to fetch the one they are signed with, and where to ask whether they were revoked. Anyone on the way can answer with a certificate of their own making, and the systems would by default connect to the first kind of address before they trust anything. In a trial, Windows did, and waited 10 seconds for a server that did not answer.

So both are told not to fetch what a server leaves out. Microsoft recommends to leave this on, for servers that are set up wrongly. A server that does not send its intermediates is refused then, unless Windows or macOS already has them, as from another program's connection. It may work on one machine and not on another. On Linux it is always refused.

Windows is also asked twice: without revocation first, and with it only if it found nothing wrong. An address that does not fit is known only to `tls.c`, so Windows may ask about revocation then too, but only where a trusted authority says.

### Revocation

Windows is asked to check the server's own certificate, and to take no more than 10 seconds for that in all. With servers that never answered, it took 8.8. If nobody can say whether it was revoked, it is taken, as browsers do: otherwise, an authority's server that is down would take all of its customers' servers with it, and someone on the way who drops the question could do the same. That person can also hide that a certificate was revoked. macOS goes by the lists that it keeps; as it may not fetch anything, it does not ask on the network either, as far as Apple's published source shows. On Linux, nobody looks.

With OCSP, asking tells the authority which certificate is meant, and so which server this machine connects to. With a list, as Let's Encrypt has it, it tells only which list. Either may go over plain HTTP, where others can read it. Those on the way to the server see its name in the TLS handshake anyway, but the authority does not. This is so for every program on Windows that asks.

A certificate that was revoked is `Failure::Revoked`, which is not to be confused with an authority that nobody knows.

### Limits

- **The call may wait for the network** on Windows, for an authority of Microsoft's list that the machine does not have yet, and for what was revoked. How long the first may take is not known. The call is made in `Stream::receive`, so a client must not do its handshake in the thread that draws its window.
- **macOS has rules of its own** for certificates, also for those of an authority that the user added: among them, a server's may hold for at most 825 days (<https://support.apple.com/en-us/103769>).
- **Name constraints.** Windows and macOS know them. But the library reads the certificates first, and refuses one that marks them as critical, as RFC 5280 wants it. So an authority of one's own that has such constraints works only if they are in the root, which the server does not send. On Linux it does not work at all. Constraints that are not marked so are ignored on Linux (ADR 0061).
- **Certificates that the library cannot read**, as those with a P-521 key, are refused before the system is asked.
- **An intermediate that does not hold yet** is reported as expired by Windows and macOS.
- **The first ten certificates** that the server sends are shown to the system, and no more.
- **An authority of one's own on Linux** counts once it is in the one file, so it has to be added with the distribution's own tool, such as `update-ca-certificates`.
- **An answer about revocation that is signed with SHA-1** counts as none on Windows, so the certificate is taken.

## Alternatives

- **Reading the systems' lists of authorities**, and checking everything in the library. It would be the same code everywhere, but would miss what is said above, and refuse servers whose authority Windows has not fetched yet.
- **Shipping a list**, as Mozilla's. It would need a release whenever that changes, and would not know the user's own authorities.
- **The system's judgement only.** Then a mistake in the binding would decide alone.
- **Certificates of the distribution one by one**, from a folder. Not needed by any distribution tried.

## Verification

- **A stand-in for the system** gives every answer there is, on all three systems: what it is asked, what becomes of the answer, and that it cannot let in a certificate for another host.
- **Windows and macOS judge certificates made for the test**, up to an authority that only the test trusts, so nothing is added to the machine: names, dates to the second, a missing intermediate, another authority, an intermediate that is for mail, and one that is signed with SHA-1. The machine's own trust refuses them. Addresses, which `tls.c` checks, are tried in the same handshakes.
- **A public server's certificates** (`letsencrypt.org`'s), at a fixed time, by the machine's own trust, on all three systems in CI.
- **By hand on Windows 11**: seven servers on the internet, and Let's Encrypt's twelve test sites. The four with a valid certificate are taken, the four with an expired one and the four with a revoked one refused as what they are. The call took 0.03 to 2.2 s, in a program that was started anew for each.
- **By hand on Linux** (Debian): the same seven servers. Of Let's Encrypt's twelve sites, the six with the new roots are refused, as Debian's list does not have these yet. Of the other six, the two valid ones and the two revoked ones are taken, and the expired ones refused. curl and OpenSSL agree on the four of these that were tried with them. With the files of Fedora, openSUSE, Arch Linux and AlmaLinux 9, a server is taken. Alpine's file was found, but not tried. Ubuntu's container image has no such file, and `ClientConfig::system` reports that.
- **A server of our own that never answers**, named in a certificate as the place for the missing one and for revocation: Windows does not connect to it for a certificate that nobody trusts, or one whose intermediate is missing.
- The structures' sizes and places are those that Microsoft's compiler gives, for 64 bits and for 32. The tests pass on both.
- Of 41 deliberate breakages, all tried on Windows, 35 fail a test. Three need the network and are seen only by hand: revocation not asked, or reported as something else, and the missing certificate fetched. None was in the part for macOS, which Windows does not compile. Three changed nothing that was seen: Windows looks at no name if it is given none, at the purpose already when it builds the chain, and did not ask about revocation for an authority that it does not know, even when told to at once.

Not tried: an authority added to the system by hand, which would have changed the development machine; and a server on the internet from macOS.

## Consequences

- The client trusts whom the system trusts, within the limits above. That includes an authority that the user added.
- The decision differs from one system to another, and changes with their updates.
- `duydas-sys` links `crypt32` on Windows and the Security framework on macOS.
- Next: the client's end of HTTP and WebSocket, then storage.
