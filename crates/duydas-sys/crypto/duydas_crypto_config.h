/*
 * TF-PSA-Crypto's configuration for Duydaş (ADR 0049), in place of the release's
 * include/psa/crypto_config.h, which enables nearly everything.
 *
 * Only what Duydaş calls is enabled, so that nothing else is compiled in: an option is added by
 * the change that first uses it, with its tests.
 */
#ifndef DUYDAS_CRYPTO_CONFIG_H
#define DUYDAS_CRYPTO_CONFIG_H

#define TF_PSA_CRYPTO_CONFIG_VERSION 0x01000000

/* SRTP (RFC 3711, RFC 7714) and STUN (RFC 8489): HMAC-SHA-1, AES in counter mode, AES-GCM.
 * WebSocket's handshake (RFC 6455) takes SHA-1 by itself. */
#define PSA_WANT_ALG_SHA_1 1
#define PSA_WANT_ALG_HMAC 1
#define PSA_WANT_ALG_CTR 1
#define PSA_WANT_ALG_GCM 1
#define PSA_WANT_KEY_TYPE_HMAC 1
#define PSA_WANT_KEY_TYPE_AES 1

/* DTLS-SRTP (ADR 0053): P-256 keys, signing with ECDSA and agreeing with ECDH, SHA-256 for
 * fingerprints, and TLS 1.2's PRF for the master secret and the exporter. Certificates are
 * parsed and written in DER, through the PK and ASN.1 modules. */
#define PSA_WANT_ECC_SECP_R1_256 1
#define PSA_WANT_KEY_TYPE_ECC_PUBLIC_KEY 1
#define PSA_WANT_KEY_TYPE_ECC_KEY_PAIR_BASIC 1
#define PSA_WANT_KEY_TYPE_ECC_KEY_PAIR_IMPORT 1
#define PSA_WANT_KEY_TYPE_ECC_KEY_PAIR_EXPORT 1
#define PSA_WANT_KEY_TYPE_ECC_KEY_PAIR_GENERATE 1
#define PSA_WANT_ALG_ECDSA 1
#define PSA_WANT_ALG_ECDH 1
#define PSA_WANT_ALG_TLS12_PRF 1
#define PSA_WANT_KEY_TYPE_DERIVE 1
#define MBEDTLS_MD_C
#define MBEDTLS_PK_C
#define MBEDTLS_PK_PARSE_C
#define MBEDTLS_PK_WRITE_C
#define MBEDTLS_ASN1_PARSE_C
#define MBEDTLS_ASN1_WRITE_C

/* TLS 1.3 (ADR 0061): its key schedule, key agreement on X25519 besides P-256, and what the
 * certificates of public authorities take: P-384, RSA (to verify only), SHA-384 and SHA-512.
 * Certificates and keys come in PEM, and issue.c writes it. */
#define PSA_WANT_ALG_HKDF_EXTRACT 1
#define PSA_WANT_ALG_HKDF_EXPAND 1
#define PSA_WANT_ECC_MONTGOMERY_255 1
#define PSA_WANT_ECC_SECP_R1_384 1
#define PSA_WANT_ALG_SHA_384 1
#define PSA_WANT_ALG_SHA_512 1
#define PSA_WANT_KEY_TYPE_RSA_PUBLIC_KEY 1
/* No RSA private key is ever used, but without this x509_oid.c knows no RSA signatures. */
#define PSA_WANT_KEY_TYPE_RSA_KEY_PAIR_BASIC 1
#define PSA_WANT_ALG_RSA_PKCS1V15_SIGN 1
#define PSA_WANT_ALG_RSA_PSS 1
#define MBEDTLS_BASE64_C
#define MBEDTLS_PEM_PARSE_C
#define MBEDTLS_PEM_WRITE_C

/* Handshakes take less than half as long with these two: the reduction made for each NIST prime,
 * and Project Everest's code for X25519's shared secret, which is formally verified. */
#define MBEDTLS_ECP_NIST_OPTIM
#define MBEDTLS_ECDH_VARIANT_EVEREST_ENABLED

/* No MBEDTLS_HAVE_TIME: with it, a DTLS hello tells this machine's clock. tls.c checks the
 * dates of certificates against the time it is given. */

/* PBKDF2, for the password that PostgreSQL asks for (SCRAM-SHA-256, RFC 7677; ADR 0064). */
#define PSA_WANT_ALG_PBKDF2_HMAC 1

/* The random generator: CTR_DRBG, which runs AES on single blocks, seeded from the operating
 * system (BCryptGenRandom, getrandom, /dev/random) through the entropy module, which mixes
 * what it gathers with SHA-256. */
#define PSA_WANT_ALG_ECB_NO_PADDING 1
#define PSA_WANT_ALG_SHA_256 1
#define MBEDTLS_CTR_DRBG_C
#define MBEDTLS_PSA_BUILTIN_GET_ENTROPY

#define MBEDTLS_PSA_CRYPTO_C
/* Keys live in memory only, as many as there are sessions. */
#define MBEDTLS_PSA_KEY_STORE_DYNAMIC

/* AES-NI and the Armv8 cryptography extension where the processor has them, chosen at run time;
 * table-based AES otherwise. */
#define MBEDTLS_HAVE_ASM
#define MBEDTLS_AESNI_C
#define MBEDTLS_AESCE_C

/* Voice, the network and the interface run on threads of their own. Windows has no pthreads:
 * there the library locks through threading_alt.h, which glue.c fills in with SRW locks. */
#define MBEDTLS_THREADING_C
#if defined(_WIN32)
#define MBEDTLS_THREADING_ALT
#else
#define MBEDTLS_THREADING_PTHREAD
#endif

#endif /* DUYDAS_CRYPTO_CONFIG_H */
