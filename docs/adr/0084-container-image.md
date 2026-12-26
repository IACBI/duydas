# 0084. A container image that anyone can build, and none that is published yet

- Status: Accepted
- Date: 2026-12-26

## Context

Many who host things themselves do it with Docker. For the server that means a program, a database beside it, a certificate and a password, put together in a safe way. There is no release of Duydaş yet (ADR 0072), and an image on a registry is one.

## Decision

**The repository has the recipe, not the image.** `apps/duydas-server/Dockerfile` builds it from the source, and `compose.yaml` beside it starts it with its database. Publishing comes with the first release, with a decision about signatures and who may do it.

**The image is Debian's smallest with the program in it.** The program needs the C library and the list of authorities, for a database on another machine. It is not linked statically: musl, which that would take, was not tested with this server. Debian's shell is there for the operator's commands and for looking around.

**Both base images are named by their digest,** so the same source gives an image from the same parts. Dependabot proposes newer ones each week. That is also how fixes of the C library come in, so an operator has to get the new source and build it to have them. PostgreSQL is not named so: an operator should get its fixes also without a new version of Duydaş, and a new major version would not start on the old data.

**The server has as few rights as it can have.** It runs as user 10001, who owns nothing. With Compose, its file system is read-only, it has no capabilities and cannot get any. The database is on a network of its own, without a way in or out, so the connection to it has no TLS there. Only the machine itself can reach it, and needs its password.

**It does not start with TLS missing.** In the image it listens on all addresses, as a container has to. By the rule of ADR 0072 it then wants a certificate, or to be told that a proxy is in front of it. Nothing in the image says so by itself.

**Secrets are files** that are mounted, never variables or parts of the image. What the build gets to see leaves out the folder `secrets`.

## Limits

- **Whether the server is well** can still not be asked (ADR 0072), so there is no health check for it. Docker starts it again if it ends.
- **Where clients come from** is not always known: Docker Desktop, for example, passes connections on from an address of its own. Then all clients share the limits of one address. On Linux it is known, for IPv6 only because the network has IPv6 too.
- **Before an image is published,** its notices have to be looked at again. Those of Mbed TLS, libsodium, Rust's standard library and the list of authorities are in it, and `NOTICE` also names parts that only the app has.
- **Only for the machine's own processor type.** It should build on ARM too, but that was not tried.

## Alternatives considered

- **An image with nothing but the program** (`scratch` or distroless). The operator's commands would work, but there is no way to look at a file or a permission when something is wrong, and a user on their first evening will need that.
- **Alpine**, which is smaller. It has musl.
- **The database in the same image.** One container for two programs hides which of them failed, and nobody could upgrade PostgreSQL by itself.

## Testing

`.github/scripts/image.sh` builds the image, starts it with Compose, makes a user, signs in over HTTPS with the right and with a wrong password, looks whether the server and the database's network have the few rights that they should, renews the certificate, and stops it. CI runs it for each change. An independent review followed the guide on Linux as a user without special rights, and saw the clients' own addresses over IPv4 and IPv6.
