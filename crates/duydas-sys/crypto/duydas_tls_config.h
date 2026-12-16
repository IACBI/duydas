/*
 * Mbed TLS's configuration for Duydaş (ADR 0049), in place of the release's
 * include/mbedtls/mbedtls_config.h.
 *
 * Nothing of TLS, DTLS or X.509 is enabled yet: DTLS-SRTP turns on what it needs when it comes,
 * with its tests. The library's TLS sources compile to nothing until then.
 */
#ifndef DUYDAS_TLS_CONFIG_H
#define DUYDAS_TLS_CONFIG_H

#define MBEDTLS_CONFIG_VERSION 0x04000000

#endif /* DUYDAS_TLS_CONFIG_H */
