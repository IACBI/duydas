/*
 * Mbed TLS's configuration for Duydaş (ADR 0049), in place of the release's
 * include/mbedtls/mbedtls_config.h.
 *
 * Only what Duydaş calls is enabled: an option is added by the change that first uses it, with
 * its tests.
 */
#ifndef DUYDAS_TLS_CONFIG_H
#define DUYDAS_TLS_CONFIG_H

#define MBEDTLS_CONFIG_VERSION 0x04000000

/* DTLS-SRTP (RFC 5764, ADR 0053): DTLS 1.2, both ends, with the use_srtp extension. The keying
 * material is exported by dtls.c, not by the library's MBEDTLS_SSL_KEYING_MATERIAL_EXPORT, which
 * crashes on a DTLS server (dtls.c says why). */
#define MBEDTLS_SSL_TLS_C
#define MBEDTLS_SSL_CLI_C
#define MBEDTLS_SSL_SRV_C
#define MBEDTLS_SSL_PROTO_TLS1_2
#define MBEDTLS_SSL_PROTO_DTLS
#define MBEDTLS_SSL_DTLS_SRTP

/* TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 on P-256, which WebRTC requires (RFC 8827 section 6.5),
 * and nothing else. */
#define MBEDTLS_KEY_EXCHANGE_ECDHE_ECDSA_ENABLED
#define MBEDTLS_SSL_CIPHERSUITES MBEDTLS_TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256

/* The extended master secret (RFC 7627), and replayed records dropped (RFC 6347 section
 * 4.1.2.6). */
#define MBEDTLS_SSL_EXTENDED_MASTER_SECRET
#define MBEDTLS_SSL_DTLS_ANTI_REPLAY

/* A client answers a HelloVerifyRequest, as RFC 6347 section 4.2.1 requires of every client. The
 * SFU sends none, and is to take DTLS only from the path ICE selected (ADR 0053). */
#define MBEDTLS_SSL_DTLS_HELLO_VERIFY

/* Certificates: each end makes its own, self-signed, and takes the peer's by the SHA-256
 * fingerprint signalled for it (RFC 8122). The trusted-certificate callback stands in for a
 * certificate authority, which there is none of. */
#define MBEDTLS_X509_USE_C
#define MBEDTLS_X509_CRT_PARSE_C
#define MBEDTLS_X509_CREATE_C
#define MBEDTLS_X509_CRT_WRITE_C
#define MBEDTLS_X509_TRUSTED_CERTIFICATE_CALLBACK

/* Records are small: a handshake message here is under a kilobyte, and nothing else goes over
 * DTLS. 16 KiB each way, the default, would be held for every session the SFU serves. */
#define MBEDTLS_SSL_IN_CONTENT_LEN 4096
#define MBEDTLS_SSL_OUT_CONTENT_LEN 4096

#endif /* DUYDAS_TLS_CONFIG_H */
