# 0068. Passwords: Argon2id from a part of libsodium

- Status: Accepted
- Date: 2026-12-22

## Context

The server is about to have accounts. The threat model asks for passwords hashed with Argon2id, so that whoever gets hold of the database has to spend memory and time on each guess. Mbed TLS (ADR 0049) does not have Argon2. It has PBKDF2, which takes no memory, so that graphics cards guess many times faster than the server checks.

ADR 0021 allows cryptography from audited libraries, and none written by hand.

| | For | Against |
|---|---|---|
| **libsodium** | Maintained, with signed releases, and used widely. Fast code for each processor, chosen at run time. ISC license | A third library in C |
| The reference implementation | Small, and the origin of the others | No change to its code since 2021 |
| OpenSSL 3.2 or later | Widely used | Very large, next to Mbed TLS, for one function |
| PBKDF2 from Mbed TLS | Nothing new | Weaker, and not what the threat model promises |

## Decision

**Argon2id comes from libsodium 1.0.22, and only that part of it is in the repository.** 43 source files and headers of the release are in `crates/duydas-sys/vendor/libsodium`, byte for byte, with its license, authors and readme: Argon2, BLAKE2b under it, and the helpers that both call. Everything else in libsodium would be a second copy of what Mbed TLS does here.

- **Not the newest release.** 1.0.23 came out the day before this was written. The files that are used differ in about 225 lines. None changes a hash, and none fixes a known flaw, but some make the code more robust, such as a barrier that keeps compilers from shortening the comparison of two hashes. The release that others have used for eight months seems the safer one for now, and the next update takes them in.
- **Where it is from** was checked once by hand: the author's Ed25519 signature of the release, with the key from libsodium's documentation, and the same SHA-256 in Homebrew's formula. From then on `.github/scripts/verify-libsodium.sh` checks the files against a manifest in every CI run, and the manifest against the release each week, as for Mbed TLS and libopus.
- **What the part needs from the rest** is in `crates/duydas-sys/crypto/argon2.c`: random bytes, which are those of Mbed TLS's generator, and what happens if there are none, or if a function is called against its rules. Both end the process, as in libsodium. No input from outside leads there.
- **The code for AVX-512, AVX2, SSSE3 and NEON is chosen as libsodium does it**, at run time by what the processor has.

`duydas_sys::crypto::password` has three functions. `hash` makes the text that is stored, `verify` compares, and `is_made_with` says whether the cost is the one that is wanted now. The text is the usual one, `$argon2id$v=19$m=…,t=…,p=1$…$…`, with a random salt of 16 bytes and a hash of 32. A text that cannot be read, or whose salt or hash has another length, is an error and not a wrong password. So is one that asks for more memory or passes than the caller allows, so that a damaged row cannot take all the memory or run for hours.

**The cost is up to the caller.** OWASP names 19 MiB with 2 passes as the least, or something equally strong. On the development computer (Core i5-11400H, Windows 11), busy with other programs, one check took:

| Memory | Passes | Median |
|---|---|---|
| 46 MiB | 1 | 43 ms |
| 19 MiB | 2 | 31 ms |
| 64 MiB | 3 | 167 ms |

`cargo run --release -p duydas-sys --example password` measures it on another one.

## Limits

- **The audit is old.** Matthew Green (Cryptography Engineering) assessed libsodium 1.0.12 and 1.0.13 in 2017, with password hashing in its scope. None of the six findings, all "low" or "info", concerns Argon2 or BLAKE2b. But Argon2id was new in 1.0.13 and was only looked at among the changes from 1.0.12. The code for AVX-512 and NEON, the Base64 code and many changes to the rest came later, and no newer independent assessment was found. The report was read in [an archived copy](https://arquivo.pt/noFrame/replay/20241020114702id_/https://www.privateinternetaccess.com/blog/libsodium-v1-0-12-and-v1-0-13-security-assessment/) of its web page. The comparisons below are there because of this.
- **If memory runs out, Linux may end the process.** It gives more memory than it has, and notices when it is used, so there is not always an error.
- **A check blocks its thread and takes its memory.** The server has to do them away from the event loop, and only a few at once.
- **The memory is not wiped afterwards.** libsodium turned that off in 2017, as it takes too long on servers. It goes back to the system at once, so that it does not turn up in the process again. With its first blocks, a guess would cost far less than with the hash. But whoever can read the server's memory can also read passwords as they arrive.
- **There is no key of the server's own in the hash** (a "pepper"). libsodium's public functions do not offer it for Argon2.

## How it was tested

- The reference implementation's test vectors for Argon2id with one lane, except the one with 256 MiB.
- 400 random passwords, salts and costs against `argon2-cffi` 25.1.0, which is built on the reference implementation: each side accepted what the other had made. This was done four times by hand, with the code for AVX-512, AVX2, SSSE3 and no extension. NEON is only tested with the vectors, by CI on macOS.
- An independent review found that Argon2's memory stayed in the process on Linux (78 MB after four threads had each made three hashes, and 3 MB now), and that the stored text alone decided how much a check takes. Both are fixed.
- Texts that are cut, changed or out of range, passwords with a NUL, empty and very long ones, and eight threads at once.

## Consequences

- Accounts can store passwords, which comes next.
- `NOTICE` names libsodium, and ADR 0021 lists it as the third library.
- To update: change the version and the SHA-256 in the script, check the signature, replace the files, make the manifest anew, and run the script, the tests and the comparison above.
