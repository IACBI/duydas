# 0049. Cryptography: vendored Mbed TLS, configured down to what Duydaş calls

- Status: Accepted
- Date: 2026-12-16

## Context

ADR 0021 takes cryptography from outside, from audited libraries: TLS, DTLS-SRTP, and the primitives they need. Step 7 now needs them:

- **SRTP** (RFC 3711, RFC 7714): AES in counter mode with HMAC-SHA-1, or AES-GCM;
- **STUN's MESSAGE-INTEGRITY** (RFC 8489), for ICE: HMAC-SHA-1;
- **the DTLS-SRTP handshake** (RFC 5764): DTLS 1.2 with the `use_srtp` extension, the keying-material exporter (RFC 5705), and P-256 keys for ECDSA certificates and ECDHE.

Step 8 will need TLS 1.3 for HTTPS and WebSocket. One library should cover all of it, so that one set of fixes and one configuration cover both. It also has to build the way libopus does (ADR 0045): from sources in the repository, with the build script and the platform's C compiler alone. No CMake, Perl, Go, NASM or C++.

The candidates:

- **OpenSSL 3** does DTLS with SRTP and the exporter. Its build is configured by Perl scripts that generate headers, and it is the largest of these.
- **BoringSSL** does too, but its README says it is "not intended for general use", with "no guarantees of API or ABI stability". Its build is CMake. On Windows its assembly needs NASM, and it is written in C++.
- **AWS-LC**, a FIPS-validated fork of BoringSSL with versioned releases, has the same build: CMake, Perl and Go (or files they generated beforehand), NASM on Windows, and C++.
- **rustls** has no DTLS. Its cryptography comes from aws-lc-rs or ring, so C and assembly again.
- **Mbed TLS** does DTLS 1.2 with DTLS-SRTP and the exporter, and TLS 1.3. It is C99 with no separate assembly files. AES-NI comes through intrinsics with MSVC, and through inline assembly with gcc and clang, which also multiply big numbers in inline assembly. The Armv8 cryptography extension comes through intrinsics. AES-NI is detected at run time; the Armv8 extension is detected on Linux and assumed elsewhere. Its releases carry their generated files, so no Python or Perl is needed. A configuration header decides what is compiled in at all. Its license is Apache-2.0 (or GPL-2.0-or-later), the same as Duydaş's.

  Mbed TLS is a Trusted Firmware project. Version 4.1, with TF-PSA-Crypto 1.1, is a long-term support release, supported until March 2029 (its `BRANCHES.md`). It is fuzzed in OSS-Fuzz. Google commissioned an independent audit of Mbed TLS 3.6.2 from Calif in 2025. It found one high and four medium issues, which 3.6.4 fixed. [The report](https://github.com/califio/publications/blob/main/security-audits/mbed-tls-3.6.2/Mbed-TLS-3.6.2-Security-Audit-Report.pdf) is public.

  It has had less scrutiny than OpenSSL or BoringSSL. The audit was of 3.6, not 4.x. The 4.1.2 release alone fixed 22 advisories.

  - Thirteen are in parts Duydaş does not enable and has no plan to: renegotiation, session tickets and resumption, SNI, CRLs, PKCS #5 and #12, EC J-PAKE, unauthenticated CCM*, the optional p256-m driver, and AES tables kept in ROM.
  - The other nine are in parts it uses or will use. Three are Spectre-PHT side channels: in hardware AES and GCM, in ECDSA, and in PSA's loading of elliptic-curve keys. The rest are in TLS 1.2 and 1.3 handshakes and in X.509 name matching.

## Decision

Mbed TLS. It builds like libopus, and its configuration keeps out nearly all the code Duydaş does not call. The smaller set of what is compiled in is the main defense against its weaker record.

This departs from ADR 0021's "audited": the audited line is 3.6, whose support ends in March 2027, three months from now. 4.1 is its successor, taken for its support until 2029 and for the PSA API that 4.x is built on.

### The sources

Mbed TLS 4.1.2, as Trusted Firmware released it, is vendored in `crates/duydas-sys/vendor/mbedtls`, byte for byte. TF-PSA-Crypto 1.1.2 is inside it, as in the release. The release tarball's SHA-256 is the one published with it, `392215e5…df0126`.

- **Kept:** `include/`, `library/`, `LICENSE`, `README.md`, `SECURITY.md` and `ChangeLog`. From `tf-psa-crypto/`: `include/`, `core/`, `dispatch/`, `extras/`, `platform/`, `utilities/`, the three drivers (`builtin`, `everest`, `p256-m`) and `LICENSE`.
- **Left out:** the tests, the programs, the documentation, the build systems' and code generators' files outside the source directories, and the test framework. That is 7.9 MB in 334 files, of the release's 56 MB in 3,159.

`crates/duydas-sys/vendor/mbedtls.sha256` lists every vendored file with its SHA-256. `.github/scripts/verify-mbedtls.sh` checks it as the libopus script does (ADR 0045):

- with `--offline`, in CI's required lint job, against the manifest;
- online, in the `Mbed TLS` workflow, weekly, by hand, and on pull requests that touch the vendored sources. It downloads the release from GitHub, checks its SHA-256, and checks the kept parts against the manifest.

To update, change the version and the SHA-256 in the script. Then replace the vendored tree with the new release's kept parts, regenerate the manifest with the script's `hashes` function, and run the script and the tests.

### The configuration

The release's own configuration enables nearly everything. Duydaş replaces it with two headers of its own in `crates/duydas-sys/crypto`, named to the library by `TF_PSA_CRYPTO_CONFIG_FILE` and `MBEDTLS_CONFIG_FILE`. **An option is enabled by the change that first uses it, with its tests.** Today that is:

- **HMAC with SHA-1, AES in counter mode, and AES-GCM,** for SRTP and STUN.
- **HMAC with SHA-256 and PBKDF2,** for signing in to PostgreSQL (ADR 0064).
- **The random generator.** CTR_DRBG with AES-256, seeded and reseeded from the operating system: `BCryptGenRandom` on Windows, `getrandom` on Linux, and `/dev/random` on macOS. The entropy module mixes what it gathers with SHA-256, so SHA-256 is enabled too, and so are single AES blocks.
- **AES-NI and the Armv8 cryptography extension,** where the processor has them.
- **Threads.** Voice, the network and the interface each run on their own, and the library locks its key store and generator. It uses pthreads on Linux and macOS. Windows has none, so there `crypto/glue.c` gives the library slim reader/writer locks and condition variables through `MBEDTLS_THREADING_ALT`.
- **Keys in memory only** (no persistent key storage), in a key store that grows with the number of sessions.
- **One exception to the rule above: P-256 keys with ECDSA and ECDH,** which DTLS-SRTP uses (ADR 0053). The library does not compile with MSVC without a public-key type: `pk.h` then declares a zero-length array, which C forbids and only GCC and Clang accept. With public keys alone it compiles but does not link, because that code calls the key pairs' arithmetic.

When this was decided, nothing of TLS, DTLS or X.509 was enabled, and those sources compiled to nothing. DTLS-SRTP has since enabled what it uses: DTLS 1.2, `use_srtp` and X.509 certificates (ADR 0053). So has TLS 1.3 (ADR 0061). It sends the server's name, but does not use the server's SNI callback, which the advisories above are about. The glue refuses to compile unless both headers are the ones in effect and the library locks, since the release's own configuration would otherwise build quietly, without threads.

### The build

`duydas-sys`'s build script builds Mbed TLS beside libopus, with the same compiler and flags (ADR 0045), and archives it as `duydas_mbedtls`. The script's shared part, which finds the compiler and compiles in parallel, is now in `build/compiler.rs`; libopus is in `build/opus.rs`, and Mbed TLS in `build/mbedtls.rs`.

Every source file that the release's Makefiles compile is compiled. The configuration alone decides what ends up in them. On Windows, the library links `bcrypt` for its entropy. On the development machine, a rebuild of both libraries takes about 16 s.

### The binding

`duydas_sys::crypto` is a thin, safe binding.

PSA, the library's API, keeps key attributes and operations in structures whose layout is its own. Inline functions and macros set them up, and Rust cannot call those. So `crypto/glue.c` sits between them. Its functions take and return only integers, pointers and lengths, so Rust never needs a structure's layout or an algorithm's encoding. PSA's status codes are generated from `psa/crypto_values.h` by the build script, as libopus's are from its header.

- `HmacSha1` takes keys of 1 to 8191 bytes. It tags a message that can come in up to eight parts, as SRTP tags a packet and then its rollover counter. Tags may be cut to 4 to 20 bytes, and are verified in constant time.
- `AesCtr` applies the key stream from a 16-byte counter block. The block counts up as one big-endian 128-bit number. SRTP's block counts only in its last 16 bits, which gives the same blocks for any packet under 1 MiB.
- `AesGcm` seals and opens with a 12-byte nonce and a 16-byte tag. A tag that does not match leaves nothing of the plaintext in the output.
- `dtls` drives a DTLS-SRTP handshake, in `crypto/dtls.c` (added with ADR 0053).
- `fill_random` gives random bytes. `wipe` zeroes a secret held in Rust's memory with the library's `mbedtls_platform_zeroize` (added with SRTP, ADR 0050). `keys_in_use` counts the keys the library holds, for diagnostics and tests. The library reads its key store unlocked for that count, so the glue takes the library's key-slot lock around it, as other threads import and drop keys.

Keys are imported into the library, which keeps them and wipes them when the Rust value is dropped. Every key may be used from several threads at once. The library starts on first use, from whichever thread is first. If that fails, with no entropy from the system yet for instance, the call fails and the next one tries again.

### ADR 0021's list

Neither library is a crate, so `deny.toml` does not see them. Their licenses are recorded in `NOTICE`. CI checks their sources against manifests made from the releases, and weekly workflows check those manifests against the releases. ADR 0021 lists both.

## Tests

The binding's tests run in CI on Windows (MSVC), Linux (gcc), and macOS on Apple silicon and Intel (Apple clang). Before the pull request they also ran locally on Windows, and on Linux x86-64 and AArch64 (gcc 14, in Docker, AArch64 under emulation). The test vectors were first checked against OpenSSL, through Python's `cryptography`.

- The library is the vendored release.
- HMAC-SHA-1 gives the tags of RFC 2202's seven cases, and case 5 cut to 96 bits.
- A message split into three parts, at every pair of points, gets the tag of the whole.
- Every bit flipped, in a tag of 20, 10 or 4 bytes, or in the message, fails verification, and so does another key. Tags of 0 to 3 bytes or over 20 are refused, and so are keys of none or 8192 bytes.
- AES in counter mode gives the ciphertexts of NIST SP 800-38A, F.5.1 and F.5.5. Any length is the start of the same key stream, and the counter carries across bytes.
- AES-GCM gives the ciphertexts and tags of the GCM specification's test cases 2, 3, 4 and 16, and opens them.
- Any bit changed in the ciphertext, the tag, the additional data or the nonce, or another key, is refused, and the output holds zeros after it.
- Outputs too small are refused. AES keys are 16, 24 or 32 bytes and nothing else.
- Random bytes have about half their bits set, within six standard deviations, and a megabyte of them every byte value.
- Eight threads use one shared HMAC key, one shared GCM key, keys of their own and the generator, and count the keys, 200 times each.
- In a test binary of its own: dropped keys leave the library, and keys that are refused are never held.

Breaking the binding on purpose fails a test each time:

- tags never cut;
- verification that always succeeds;
- only a message's first part tagged;
- the counter block ignored;
- no locks on Windows;
- keys never destroyed;
- a bad tag reported as another error;
- the counter mode's output length not checked, which would let the library write past the output;
- a tag's length not checked.

On the development machine (i5-11400H, release build, medians), one voice packet costs 2.5 µs with AES-128 in counter mode and an 80-bit HMAC-SHA-1 tag, or 1.2 µs with AES-128-GCM. The packet is a 12-byte RTP header and 160 bytes of Opus, 20 ms at 64 kbit/s. At 50 packets a second, protecting them takes about 0.013% of one core; checking the other side's is the same work, but was not measured. A STUN message's tag costs 1.4 µs, and a key's import and drop 0.4 µs.

## Consequences

- Duydaş's cryptography comes from one library, configured to what it calls. Every option added later is a decision with its own tests. The configuration headers show what was chosen; the library adds what those choices depend on, such as big-number and elliptic-curve arithmetic and ASN.1.
- Mbed TLS's fixes reach Duydaş only when the vendored release is updated. The weekly check shows that the tree is still what it claims to be, not that a newer release or an advisory exists, so Mbed TLS's security advisories need following.
- The build compiles 114 more C files from the release, and the glue. Mbed TLS is the second library in `NOTICE`.
- On Windows the library's locks are Duydaş's own, in `glue.c`. Without them the library does not start, which every test sees; that they lock correctly is shown only by the threads test.
- P-256 with ECDSA and ECDH is compiled in before anything uses it, because MSVC needs it.
- Not verified yet: Linux AArch64 on real hardware rather than emulation, the cost on slower machines, and a start retried after the system gave no entropy, which no test can bring about. Windows on ARM would use table-based AES: `aesce.h` tests for `MSC_VER`, not `_MSC_VER`, so MSVC never compiles the Armv8 path.
- Next in step 7: SRTP on this binding, ICE with STUN, then the DTLS-SRTP handshake. That handshake enables DTLS 1.2, `use_srtp`, the exporter and X.509 certificates in the configuration.
