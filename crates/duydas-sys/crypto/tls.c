/*
 * TLS 1.3 as duydas_sys::crypto::tls drives it (ADR 0061), on Mbed TLS.
 *
 * Sans-IO, as dtls.c is: the caller hands in the bytes that came and room for what is to be sent,
 * and the library's I/O callbacks read and write those. The structures stay here; Rust holds
 * pointers to them and passes only integers, pointers and lengths.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <mbedtls/build_info.h>
#include <mbedtls/oid.h>
#include <mbedtls/pk.h>
#include <mbedtls/platform.h>
#include <mbedtls/platform_util.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <psa/crypto.h>

#if !defined(MBEDTLS_SSL_PROTO_TLS1_3) || defined(MBEDTLS_SSL_SESSION_TICKETS) || \
    defined(MBEDTLS_SSL_EARLY_DATA) || defined(MBEDTLS_HAVE_TIME)
#error "duydas_tls_config.h is not the configuration being built"
#endif

/* RFC 8446 section 5.5: AES-GCM is good for 2^24.5 records of 2^14 bytes under one key, which is
 * 2^34.5 blocks. The library cannot change keys (KeyUpdate), so the session ends before. */
#define MOST_BLOCKS ((uint64_t) 1 << 34)

enum state { HANDSHAKING = 0, CONNECTED = 1, ENDED = 2, FAILED = 3 };

enum reason {
    NONE = 0,
    /* The server's certificate: no trusted authority vouches for it; it is another's; its time,
     * or that of one above it, is over or has not come; or it is unfit otherwise, with the
     * library's flags as the code. */
    UNTRUSTED = 1,
    WRONG_NAME = 2,
    EXPIRED = 3,
    NOT_YET_VALID = 4,
    UNFIT = 5,
    /* The peer sent a fatal alert, or that it is done before the handshake was. */
    ALERT = 6,
    /* The peer does not speak TLS 1.3. */
    VERSION = 7,
    /* As much was sent as one key is good for. */
    WORN = 8,
    OTHER = 9,
    /* The authority took the certificate back. */
    REVOKED = 10,
};

/* What a call left to do. */
enum left { NOTHING = 0, ROOM_FOR_OUTPUT = 1, ROOM_FOR_DATA = 2 };

/* Why an identity was refused. Apart from the library's errors, which are negative. */
enum refused {
    BAD_CHAIN = 1,
    BAD_KEY = 2,
    KEY_NOT_SUPPORTED = 3,
    NOT_ITS_KEY = 4,
    NOT_FOR_SERVERS = 5,
    CHAIN_TOO_LONG = 6,
};

static const int SUITES[] = {MBEDTLS_TLS1_3_AES_128_GCM_SHA256, 0};
static const uint16_t GROUPS[] = {MBEDTLS_SSL_IANA_TLS_GROUP_X25519,
                                  MBEDTLS_SSL_IANA_TLS_GROUP_SECP256R1,
                                  MBEDTLS_SSL_IANA_TLS_GROUP_NONE};
/* PKCS #1 v1.5 is here for the signatures in certificates. TLS 1.3 forbids it in the handshake,
 * where the library takes it nevertheless from a server that signs so. */
static const uint16_t SIGNATURES[] = {
    MBEDTLS_TLS1_3_SIG_ECDSA_SECP256R1_SHA256, MBEDTLS_TLS1_3_SIG_ECDSA_SECP384R1_SHA384,
    MBEDTLS_TLS1_3_SIG_RSA_PSS_RSAE_SHA256,    MBEDTLS_TLS1_3_SIG_RSA_PSS_RSAE_SHA384,
    MBEDTLS_TLS1_3_SIG_RSA_PSS_RSAE_SHA512,    MBEDTLS_TLS1_3_SIG_RSA_PKCS1_SHA256,
    MBEDTLS_TLS1_3_SIG_RSA_PKCS1_SHA384,       MBEDTLS_TLS1_3_SIG_RSA_PKCS1_SHA512,
    MBEDTLS_TLS1_3_SIG_NONE};
/* Signatures with SHA-2, RSA from 2048 bits. */
#define PROFILE (&mbedtls_x509_crt_profile_default)

static const char *const HTTP[] = {"http/1.1", NULL};
static const char *const POSTGRESQL[] = {"postgresql", NULL};

/* Asks the operating system whether it trusts a server: its certificates in DER, its own first, the
 * name they have to be for, or none if that is not asked, and the time in seconds since 1970.
 * Gives NONE, one of the reasons from UNTRUSTED to UNFIT, REVOKED, or something below zero if the
 * system cannot say. */
typedef int (*duydas_tls_judge)(const void *context, const uint8_t *const *certificates,
                                const size_t *lengths, size_t count, const char *name,
                                int64_t seconds);

/* More certificates than a server has reason to send are not shown to the system. */
#define MOST_JUDGED 10

typedef struct duydas_tls_config duydas_tls_config;
typedef struct duydas_tls duydas_tls;

/* What the sessions of one kind share: they only read it. */
struct duydas_tls_config {
    mbedtls_ssl_config conf;
    /* A client's, if the system says whom to trust. */
    duydas_tls_judge judge;
    const void *judge_context;
    /* A server's own chain, or the authorities a client trusts. */
    mbedtls_x509_crt *certificates;
    mbedtls_pk_context key;
};

struct duydas_tls {
    mbedtls_ssl_context ssl;
    int state;
    int reason;
    int code;
    int close_sent;
    uint64_t blocks;
    /* A client's: the time, and the address the certificate has to name, if the server is not
     * known by a name. */
    mbedtls_x509_time now;
    int64_t seconds;
    uint8_t address[16];
    size_t address_length;
    char name[256];
    const duydas_tls_config *config;
    /* For the length of a call. */
    const uint8_t *in;
    size_t in_length;
    uint8_t *out;
    size_t out_room;
};

void duydas_tls_config_free(duydas_tls_config *config)
{
    if (config == NULL) {
        return;
    }
    mbedtls_ssl_config_free(&config->conf);
    if (config->certificates != NULL) {
        /* All of the list, apart from the first one's own memory. */
        mbedtls_x509_crt_free(config->certificates);
        mbedtls_free(config->certificates);
    }
    mbedtls_pk_free(&config->key);
    free(config);
}

static int new_config(int server, duydas_tls_config **out)
{
    *out = NULL;
    duydas_tls_config *config = calloc(1, sizeof(*config));
    if (config == NULL) {
        return PSA_ERROR_INSUFFICIENT_MEMORY;
    }
    mbedtls_ssl_config_init(&config->conf);
    mbedtls_pk_init(&config->key);
    config->certificates = mbedtls_calloc(1, sizeof(*config->certificates));
    if (config->certificates == NULL) {
        duydas_tls_config_free(config);
        return PSA_ERROR_INSUFFICIENT_MEMORY;
    }
    mbedtls_x509_crt_init(config->certificates);
    mbedtls_ssl_config *conf = &config->conf;
    int ret = mbedtls_ssl_config_defaults(conf,
                                          server ? MBEDTLS_SSL_IS_SERVER : MBEDTLS_SSL_IS_CLIENT,
                                          MBEDTLS_SSL_TRANSPORT_STREAM,
                                          MBEDTLS_SSL_PRESET_DEFAULT);
    if (ret == 0) {
        mbedtls_ssl_conf_min_tls_version(conf, MBEDTLS_SSL_VERSION_TLS1_3);
        mbedtls_ssl_conf_max_tls_version(conf, MBEDTLS_SSL_VERSION_TLS1_3);
        mbedtls_ssl_conf_ciphersuites(conf, SUITES);
        mbedtls_ssl_conf_groups(conf, GROUPS);
        mbedtls_ssl_conf_sig_algs(conf, SIGNATURES);
        mbedtls_ssl_conf_cert_profile(conf, PROFILE);
        mbedtls_ssl_conf_authmode(conf, server ? MBEDTLS_SSL_VERIFY_NONE
                                               : MBEDTLS_SSL_VERIFY_REQUIRED);
        ret = mbedtls_ssl_conf_alpn_protocols(conf, HTTP);
    }
    if (ret != 0) {
        duydas_tls_config_free(config);
        return ret;
    }
    *out = config;
    return 0;
}

/* Has a client's sessions name PostgreSQL's protocol. No session may use the configuration yet. */
int duydas_tls_speak_postgresql(duydas_tls_config *config)
{
    return mbedtls_ssl_conf_alpn_protocols(&config->conf, POSTGRESQL);
}

/* The key has to be one a server can sign with here: ECDSA on P-256 or P-384. */
static int key_supported(const mbedtls_pk_context *key)
{
    psa_key_type_t type = mbedtls_pk_get_key_type(key);
    size_t bits = mbedtls_pk_get_bitlen(key);
    return PSA_KEY_TYPE_IS_ECC(type)
           && PSA_KEY_TYPE_ECC_GET_FAMILY(type) == PSA_ECC_FAMILY_SECP_R1
           && (bits == 256 || bits == 384);
}

static int load_identity(duydas_tls_config *config, const uint8_t *chain, size_t chain_length,
                         const uint8_t *key, size_t key_length)
{
    /* A positive result counts the certificates that could not be read. */
    int ret = mbedtls_x509_crt_parse(config->certificates, chain, chain_length);
    if (ret == MBEDTLS_ERR_X509_ALLOC_FAILED) {
        return ret;
    }
    if (ret != 0) {
        return BAD_CHAIN;
    }
    mbedtls_x509_crt *own = config->certificates;
    if (!key_supported(&own->pk)) {
        return KEY_NOT_SUPPORTED;
    }
    if (mbedtls_pk_parse_key(&config->key, key, key_length, NULL, 0) != 0) {
        return BAD_KEY;
    }
    if (!key_supported(&config->key)) {
        return KEY_NOT_SUPPORTED;
    }
    if (mbedtls_pk_check_pair(&own->pk, &config->key) != 0) {
        return NOT_ITS_KEY;
    }
    /* The library would leave it out, and every handshake fail. */
    if (mbedtls_x509_crt_check_key_usage(own, MBEDTLS_X509_KU_DIGITAL_SIGNATURE) != 0
        || mbedtls_x509_crt_check_extended_key_usage(
               own, MBEDTLS_OID_SERVER_AUTH, MBEDTLS_OID_SIZE(MBEDTLS_OID_SERVER_AUTH)) != 0) {
        return NOT_FOR_SERVERS;
    }
    /* RFC 8446 section 4.4.2: the message's header, two lengths, and five bytes with each. */
    size_t message = 4 + 1 + 3;
    for (const mbedtls_x509_crt *next = own; next != NULL; next = next->next) {
        message += next->raw.len + 5;
    }
    /* The record adds a byte for its type, and pads. */
    if (message > MBEDTLS_SSL_OUT_CONTENT_LEN - 64) {
        return CHAIN_TOO_LONG;
    }
    return mbedtls_ssl_conf_own_cert(&config->conf, own, &config->key);
}

/* A server's side. The chain, its own certificate first, and the key are in PEM, each with a NUL
 * at its end that its length counts. Returns 0, a library's error, or why they were refused. */
int duydas_tls_server_config(const uint8_t *chain, size_t chain_length, const uint8_t *key,
                             size_t key_length, duydas_tls_config **out)
{
    int ret = new_config(1, out);
    if (ret == 0) {
        ret = load_identity(*out, chain, chain_length, key, key_length);
    }
    if (ret != 0) {
        duydas_tls_config_free(*out);
        *out = NULL;
    }
    return ret;
}

/* Below, at or above zero, as one time is before, at or after another. */
static int compare(const mbedtls_x509_time *one, const mbedtls_x509_time *other)
{
    const int differences[6] = {one->year - other->year, one->mon - other->mon,
                                one->day - other->day,   one->hour - other->hour,
                                one->min - other->min,   one->sec - other->sec};
    for (int i = 0; i < 6; i++) {
        if (differences[i] != 0) {
            return differences[i];
        }
    }
    return 0;
}

/* Puts those that hold the longest first. The library takes the first authority that fits, and
 * without a clock it cannot pass over the old certificate of one that has a new one. */
static mbedtls_x509_crt *latest_first(mbedtls_x509_crt *list)
{
    mbedtls_x509_crt *sorted = NULL;
    while (list != NULL) {
        mbedtls_x509_crt *next = list->next;
        mbedtls_x509_crt **place = &sorted;
        while (*place != NULL && compare(&(*place)->valid_to, &list->valid_to) >= 0) {
            place = &(*place)->next;
        }
        list->next = *place;
        *place = list;
        list = next;
    }
    return sorted;
}

/* A client's side, which trusts the certificates in PEM. Those that cannot be read are counted
 * in skipped. */
int duydas_tls_client_config(const uint8_t *authorities, size_t length, int *skipped,
                             duydas_tls_config **out)
{
    *skipped = 0;
    int ret = new_config(0, out);
    if (ret == 0) {
        ret = mbedtls_x509_crt_parse((*out)->certificates, authorities, length);
        if (ret > 0) {
            *skipped = ret;
            ret = 0;
        }
    }
    if (ret != 0) {
        duydas_tls_config_free(*out);
        *out = NULL;
        return ret;
    }
    (*out)->certificates = latest_first((*out)->certificates);
    mbedtls_ssl_conf_ca_chain(&(*out)->conf, (*out)->certificates, NULL);
    return 0;
}

/* The library finds no authority, and leaves the chain untrusted for the system to judge. */
static int no_authority(void *context, mbedtls_x509_crt const *child,
                        mbedtls_x509_crt **candidates)
{
    (void) context;
    (void) child;
    *candidates = NULL;
    return 0;
}

/* A client's side, which trusts whom the system trusts. The context is kept. */
int duydas_tls_system_config(duydas_tls_judge judge, const void *context, duydas_tls_config **out)
{
    int ret = new_config(0, out);
    if (ret == 0) {
        (*out)->judge = judge;
        (*out)->judge_context = context;
        mbedtls_ssl_conf_ca_cb(&(*out)->conf, no_authority, NULL);
    }
    return ret;
}

static int names_address(const mbedtls_x509_crt *certificate, const uint8_t *address,
                         size_t length)
{
    for (const mbedtls_x509_sequence *name = &certificate->subject_alt_names; name != NULL;
         name = name->next) {
        if ((name->buf.tag & MBEDTLS_ASN1_TAG_VALUE_MASK) == MBEDTLS_X509_SAN_IP_ADDRESS
            && name->buf.len == length && memcmp(name->buf.p, address, length) == 0) {
            return 1;
        }
    }
    return 0;
}

/* What the system says of the certificates that a server sent, as the library's flags. */
static int ask_system(const duydas_tls *tls, const mbedtls_x509_crt *certificates,
                      uint32_t *flags)
{
    const uint8_t *starts[MOST_JUDGED];
    size_t lengths[MOST_JUDGED];
    size_t count = 0;
    for (const mbedtls_x509_crt *next = certificates; next != NULL && count < MOST_JUDGED;
         next = next->next) {
        starts[count] = next->raw.p;
        lengths[count] = next->raw.len;
        count++;
    }
    switch (tls->config->judge(tls->config->judge_context, starts, lengths, count,
                               tls->address_length == 0 ? tls->name : NULL, tls->seconds)) {
    case NONE:
        return 0;
    case UNTRUSTED:
        *flags |= MBEDTLS_X509_BADCERT_NOT_TRUSTED;
        return 0;
    case WRONG_NAME:
        *flags |= MBEDTLS_X509_BADCERT_CN_MISMATCH;
        return 0;
    case EXPIRED:
        *flags |= MBEDTLS_X509_BADCERT_EXPIRED;
        return 0;
    case NOT_YET_VALID:
        *flags |= MBEDTLS_X509_BADCERT_FUTURE;
        return 0;
    case REVOKED:
        *flags |= MBEDTLS_X509_BADCERT_REVOKED;
        return 0;
    case UNFIT:
        *flags |= MBEDTLS_X509_BADCERT_OTHER;
        return 0;
    default:
        return MBEDTLS_ERR_X509_FATAL_ERROR;
    }
}

/* Called for each certificate of the chain, with what the library found wrong. It adds what the
 * library does not look at: the dates, as it has no clock here, what those above the server's may
 * vouch for, and a server's address. If the system judges, it finds its own way to an authority, so
 * what the library found on its way does not count, apart from the server's own certificate. */
static int check_certificate(void *context, mbedtls_x509_crt *certificate, int depth,
                             uint32_t *flags)
{
    duydas_tls *tls = context;
    int system = tls->config->judge != NULL;
    if (system && depth != 0) {
        *flags = 0;
        return 0;
    }
    if (compare(&tls->now, &certificate->valid_from) < 0) {
        *flags |= MBEDTLS_X509_BADCERT_FUTURE;
    }
    if (compare(&tls->now, &certificate->valid_to) > 0) {
        *flags |= MBEDTLS_X509_BADCERT_EXPIRED;
    }
    if (depth == 0) {
        /* The library would take the subject's common name where there are no names, which RFC
         * 9525 section 2 does away with. */
        if (!mbedtls_x509_crt_has_ext_type(certificate, MBEDTLS_X509_EXT_SUBJECT_ALT_NAME)
            || (tls->address_length != 0
                && !names_address(certificate, tls->address, tls->address_length))) {
            *flags |= MBEDTLS_X509_BADCERT_CN_MISMATCH;
        }
    } else if (mbedtls_x509_crt_check_extended_key_usage(
                   certificate, MBEDTLS_OID_SERVER_AUTH,
                   MBEDTLS_OID_SIZE(MBEDTLS_OID_SERVER_AUTH)) != 0) {
        *flags |= MBEDTLS_X509_BADCERT_EXT_KEY_USAGE;
    }
    if (system) {
        /* The system looks at the signature too. The first certificate has the others behind it. */
        *flags &= ~(uint32_t) MBEDTLS_X509_BADCERT_NOT_TRUSTED;
        return ask_system(tls, certificate, flags);
    }
    return 0;
}

static int take_input(void *context, unsigned char *buffer, size_t length)
{
    duydas_tls *tls = context;
    if (tls->in_length == 0) {
        return MBEDTLS_ERR_SSL_WANT_READ;
    }
    if (length > tls->in_length) {
        length = tls->in_length;
    }
    memcpy(buffer, tls->in, length);
    tls->in += length;
    tls->in_length -= length;
    return (int) length;
}

static int give_output(void *context, const unsigned char *data, size_t length)
{
    duydas_tls *tls = context;
    if (tls->out_room == 0) {
        return MBEDTLS_ERR_SSL_WANT_WRITE;
    }
    if (length > tls->out_room) {
        length = tls->out_room;
    }
    memcpy(tls->out, data, length);
    tls->out += length;
    tls->out_room -= length;
    return (int) length;
}

void duydas_tls_free(duydas_tls *tls)
{
    if (tls == NULL) {
        return;
    }
    mbedtls_ssl_free(&tls->ssl);
    free(tls);
}

/* A session, which reads the config for as long as it lives. A client gives the server's name, or
 * its address in 4 or 16 bytes and no name, and the time in UTC, as year, month, day, hour, minute
 * and second, and in seconds since 1970. */
int duydas_tls_new(const duydas_tls_config *config, const char *name, const uint8_t *address,
                   size_t address_length, const int *now, int64_t seconds, duydas_tls **out)
{
    *out = NULL;
    duydas_tls *tls = calloc(1, sizeof(*tls));
    if (tls == NULL) {
        return PSA_ERROR_INSUFFICIENT_MEMORY;
    }
    mbedtls_ssl_init(&tls->ssl);
    tls->config = config;
    int ret = mbedtls_ssl_setup(&tls->ssl, &config->conf);
    if (ret == 0 && now != NULL) {
        tls->now = (mbedtls_x509_time) {.year = now[0], .mon = now[1], .day = now[2],
                                        .hour = now[3], .min = now[4], .sec = now[5]};
        if (address_length != 0 && address_length <= sizeof(tls->address)) {
            memcpy(tls->address, address, address_length);
            tls->address_length = address_length;
        }
        tls->seconds = seconds;
        if (name != NULL) {
            size_t length = strlen(name);
            if (length >= sizeof(tls->name)) {
                duydas_tls_free(tls);
                return PSA_ERROR_INVALID_ARGUMENT;
            }
            memcpy(tls->name, name, length + 1);
        }
        /* RFC 6066 section 3: an address is not sent as a name. */
        ret = mbedtls_ssl_set_hostname(&tls->ssl, name);
        mbedtls_ssl_set_verify(&tls->ssl, check_certificate, tls);
    }
    if (ret != 0) {
        duydas_tls_free(tls);
        return ret;
    }
    mbedtls_ssl_set_bio(&tls->ssl, tls, give_output, take_input, NULL);
    *out = tls;
    return 0;
}

static void fail(duydas_tls *tls, int code)
{
    tls->state = FAILED;
    tls->code = code;
    if (code == MBEDTLS_ERR_X509_CERT_VERIFY_FAILED || code == MBEDTLS_ERR_SSL_BAD_CERTIFICATE) {
        uint32_t flags = mbedtls_ssl_get_verify_result(&tls->ssl);
        tls->code = (int) flags;
        if (flags & MBEDTLS_X509_BADCERT_REVOKED) {
            tls->reason = REVOKED;
        } else if (flags & MBEDTLS_X509_BADCERT_NOT_TRUSTED) {
            tls->reason = UNTRUSTED;
        } else if (flags & MBEDTLS_X509_BADCERT_CN_MISMATCH) {
            tls->reason = WRONG_NAME;
        } else if (flags & MBEDTLS_X509_BADCERT_FUTURE) {
            /* First, as Windows calls these expired too. */
            tls->reason = NOT_YET_VALID;
        } else if (flags & MBEDTLS_X509_BADCERT_EXPIRED) {
            tls->reason = EXPIRED;
        } else {
            tls->reason = UNFIT;
        }
    } else if (code == MBEDTLS_ERR_SSL_FATAL_ALERT_MESSAGE
               || code == MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY) {
        tls->reason = ALERT;
    } else if (code == MBEDTLS_ERR_SSL_BAD_PROTOCOL_VERSION) {
        tls->reason = VERSION;
    } else {
        tls->reason = OTHER;
    }
}

/* Takes the input, and gives the data that was in it and what is to be sent. It goes on when it
 * is called again with the input that is left and the room it asked for. A client says hello when
 * it is first called. */
int duydas_tls_receive(duydas_tls *tls, const uint8_t *in, size_t in_length, size_t *taken,
                       uint8_t *data, size_t data_size, size_t *data_length, uint8_t *out,
                       size_t out_size, size_t *out_length)
{
    int left = NOTHING;
    *data_length = 0;
    tls->in = in;
    tls->in_length = in_length;
    tls->out = out;
    tls->out_room = out_size;
    while (tls->state == HANDSHAKING || tls->state == CONNECTED) {
        int ret;
        if (tls->state == HANDSHAKING) {
            ret = mbedtls_ssl_handshake(&tls->ssl);
            if (ret == 0) {
                tls->state = CONNECTED;
                continue;
            }
        } else {
            if (*data_length == data_size) {
                left = ROOM_FOR_DATA;
                break;
            }
            ret = mbedtls_ssl_read(&tls->ssl, data + *data_length, data_size - *data_length);
            /* Nothing is an empty record: take_input never tells of an end. */
            if (ret >= 0) {
                *data_length += (size_t) ret;
                continue;
            }
        }
        if (ret == MBEDTLS_ERR_SSL_WANT_READ) {
            /* The library also stops here after an alert that it passes over. */
            if (tls->in_length != 0) {
                continue;
            }
            break;
        }
        if (ret == MBEDTLS_ERR_SSL_WANT_WRITE) {
            left = ROOM_FOR_OUTPUT;
            break;
        }
        /* In a handshake, anyone could have sent it. */
        if (ret == MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY && tls->state == CONNECTED) {
            tls->state = ENDED;
            break;
        }
        fail(tls, ret);
    }
    *taken = in_length - tls->in_length;
    *out_length = out_size - tls->out_room;
    tls->in = NULL;
    tls->in_length = 0;
    tls->out = NULL;
    tls->out_room = 0;
    return left;
}

/* Whether data can be sent: the handshake is done, and neither end is. */
static int may_send(const duydas_tls *tls)
{
    return (tls->state == CONNECTED || tls->state == ENDED) && !tls->close_sent;
}

/* No less than sealing the data adds to the count, however it is cut. As data is sealed, this
 * falls by as much as the count grows, or more, so what was begun is not refused halfway. */
static uint64_t blocks_for(size_t length)
{
    return (uint64_t) length / 16 + 2 * ((uint64_t) length / 8000 + 1);
}

/* Seals data. Called again with the data that is left and room for more, if it asks for that. A
 * message that the key is not good for any more is not begun: the peer is told of the end. */
int duydas_tls_send(duydas_tls *tls, const uint8_t *data, size_t length, size_t *taken,
                    uint8_t *out, size_t out_size, size_t *out_length)
{
    int left = NOTHING;
    *taken = 0;
    tls->out = out;
    tls->out_room = out_size;
    while (*taken < length && may_send(tls)) {
        if (tls->blocks + blocks_for(length - *taken) > MOST_BLOCKS) {
            if (mbedtls_ssl_close_notify(&tls->ssl) == MBEDTLS_ERR_SSL_WANT_WRITE) {
                left = ROOM_FOR_OUTPUT;
                break;
            }
            tls->state = FAILED;
            tls->reason = WORN;
            break;
        }
        int ret = mbedtls_ssl_write(&tls->ssl, data + *taken, length - *taken);
        if (ret == MBEDTLS_ERR_SSL_WANT_WRITE) {
            left = ROOM_FOR_OUTPUT;
            break;
        }
        if (ret <= 0) {
            fail(tls, ret);
            break;
        }
        *taken += (size_t) ret;
        /* The type's byte and the tag's block count too. */
        tls->blocks += (uint64_t) ret / 16 + 2;
    }
    *out_length = out_size - tls->out_room;
    tls->out = NULL;
    tls->out_room = 0;
    return left;
}

/* Tells the peer that nothing more will be sent. */
int duydas_tls_close(duydas_tls *tls, uint8_t *out, size_t out_size, size_t *out_length)
{
    *out_length = 0;
    if (!may_send(tls)) {
        return NOTHING;
    }
    tls->out = out;
    tls->out_room = out_size;
    int ret = mbedtls_ssl_close_notify(&tls->ssl);
    *out_length = out_size - tls->out_room;
    tls->out = NULL;
    tls->out_room = 0;
    if (ret == MBEDTLS_ERR_SSL_WANT_WRITE) {
        return ROOM_FOR_OUTPUT;
    }
    tls->close_sent = 1;
    return NOTHING;
}

void duydas_tls_state(const duydas_tls *tls, int *state, int *reason, int *code)
{
    *state = tls->state;
    *reason = tls->reason;
    *code = tls->code;
}

/* Checks a chain in PEM as a client's handshake does, for a test with certificates whose keys are
 * gone. The flags are the library's. */
int duydas_tls_check(duydas_tls *tls, duydas_tls_config *config, const char *name,
                     const uint8_t *chain, size_t length, uint32_t *flags)
{
    mbedtls_x509_crt crt;
    mbedtls_x509_crt_init(&crt);
    int ret = mbedtls_x509_crt_parse(&crt, chain, length);
    if (ret == 0) {
        ret = config->judge != NULL
                  ? mbedtls_x509_crt_verify_with_ca_cb(&crt, no_authority, NULL, PROFILE, name,
                                                       flags, check_certificate, tls)
                  : mbedtls_x509_crt_verify_with_profile(&crt, config->certificates, NULL,
                                                         PROFILE, name, flags, check_certificate,
                                                         tls);
    }
    mbedtls_x509_crt_free(&crt);
    return ret;
}

/* As if so many blocks had been sent, for a test of the limit. */
void duydas_tls_wear(duydas_tls *tls, uint64_t blocks)
{
    tls->blocks += blocks;
}
