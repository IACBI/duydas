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
