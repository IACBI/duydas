/*
 * The DTLS-SRTP handshake duydas_sys::crypto::dtls drives (ADR 0053), on Mbed TLS's DTLS 1.2.
 *
 * Sans-IO: the caller hands in each datagram that came and the time, and takes out each datagram
 * to send. Mbed TLS's I/O callbacks read and write those, and its timer reads the time the caller
 * last gave. The structures stay here; Rust holds pointers to them and passes only integers,
 * pointers and lengths, as with glue.c.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <mbedtls/build_info.h>
#include <mbedtls/constant_time.h>
#include <mbedtls/pk.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <psa/crypto.h>

#if !defined(MBEDTLS_SSL_PROTO_DTLS) || !defined(MBEDTLS_SSL_DTLS_SRTP) || \
    !defined(MBEDTLS_X509_TRUSTED_CERTIFICATE_CALLBACK) || defined(MBEDTLS_SSL_RENEGOTIATION)
#error "duydas_tls_config.h is not the configuration being built"
#endif

#define FINGERPRINT 32

/* RFC 6347 section 4.2.4.1: one second, doubled at each retransmission, up to 60 s. */
#define FIRST_TIMEOUT 1000
#define LAST_TIMEOUT 60000

/* How long a client keeps saying hello: seven sends, 1 + 2 + 4 + 8 + 16 + 32 + 60 s. A server
 * waits as long for one, and then gives up as a client would. */
#define GIVE_UP 123000

/* Datagrams waiting to be sent, each after its length in two bytes. A flight here is under
 * 1 KiB; what does not fit is dropped, as a full socket buffer would drop it, and DTLS sends it
 * again. The library keeps each datagram to the MTU; one longer would be dropped too, so that
 * every one queued fits the caller's buffer. */
#define QUEUE 4096

/* RFC 5764 section 4.2: two master keys of 16 bytes and two master salts of 14, for
 * SRTP_AES128_CM_HMAC_SHA1_80. */
#define KEYING_MATERIAL 60
static const char LABEL[] = "EXTRACTOR-dtls_srtp";
#define MASTER_SECRET 48
#define RANDOM 32

enum state { HANDSHAKING = 0, CONNECTED = 1, CLOSED = 2, FAILED = 3 };

/* Why a session failed: the code's other half is Mbed TLS's or PSA's error, where there is one. */
enum reason {
    NONE = 0,
    /* The peer's certificate is not the one whose fingerprint was signalled. */
    FINGERPRINT_MISMATCH = 1,
    /* The peer stopped answering: the last retransmission went unanswered. */
    TIMEOUT = 2,
    /* The peer sent a fatal alert. */
    ALERT = 3,
    /* The peer agreed to no SRTP profile of ours, or to one with an MKI. */
    NO_SRTP = 4,
    OTHER = 5,
};

static const int SUITES[] = {MBEDTLS_TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, 0};
static const uint16_t GROUPS[] = {MBEDTLS_SSL_IANA_TLS_GROUP_SECP256R1,
                                  MBEDTLS_SSL_IANA_TLS_GROUP_NONE};
static const uint16_t SIGNATURES[] = {MBEDTLS_TLS1_3_SIG_ECDSA_SECP256R1_SHA256,
                                      MBEDTLS_TLS1_3_SIG_NONE};
static const mbedtls_ssl_srtp_profile PROFILES[] = {MBEDTLS_TLS_SRTP_AES128_CM_HMAC_SHA1_80,
                                                    MBEDTLS_TLS_SRTP_UNSET};

struct duydas_certificate {
    psa_key_id_t key;
    mbedtls_pk_context pk;
    mbedtls_x509_crt crt;
    uint8_t fingerprint[FINGERPRINT];
};

struct duydas_dtls {
    mbedtls_ssl_config conf;
    mbedtls_ssl_context ssl;
    uint16_t mtu;
    int server;
    /* Whether a handshake record has been sent: by a server, its answer to a ClientHello it took;
     * by a client, its hello, when it is made. An alert does not count. */
    int answered;
    uint64_t give_up;
    uint8_t expected[FINGERPRINT];
    int mismatch;
    uint64_t now;
    int timer_set;
    /* How many times the library has set the timer, to tell whether a step set it. */
    uint32_t timer_settings;
    uint64_t timer_start;
    uint32_t timer_intermediate;
    uint32_t timer_final;
    const uint8_t *in;
    size_t in_length;
    uint8_t queue[QUEUE];
    size_t queued;
    int state;
    int reason;
    int code;
    /* What the exporter (RFC 5705) needs, as the library hands it over during the handshake:
     * the master secret (the extended one of RFC 7627, which both ends here use), and the
     * client's random and the server's. */
    int have_master;
    uint8_t master[MASTER_SECRET];
    uint8_t client_random[RANDOM];
    uint8_t server_random[RANDOM];
};

typedef struct duydas_certificate duydas_certificate;
typedef struct duydas_dtls duydas_dtls;

void duydas_certificate_free(duydas_certificate *certificate)
{
    if (certificate == NULL) {
        return;
    }
    mbedtls_x509_crt_free(&certificate->crt);
    /* Wrapping does not own the key: it is destroyed apart. */
    mbedtls_pk_free(&certificate->pk);
    psa_destroy_key(certificate->key);
    free(certificate);
}

/* A new P-256 key pair, and a self-signed certificate for it. The certificate says nothing about
 * who holds it: the peer takes it by its fingerprint (RFC 8122), signalled apart, and a name or
 * anything particular to its making would link calls. Its dates are fixed. */
int duydas_certificate_new(duydas_certificate **out)
{
    *out = NULL;
    duydas_certificate *certificate = calloc(1, sizeof(*certificate));
    if (certificate == NULL) {
        return PSA_ERROR_INSUFFICIENT_MEMORY;
    }
    certificate->key = PSA_KEY_ID_NULL;
    mbedtls_pk_init(&certificate->pk);
    mbedtls_x509_crt_init(&certificate->crt);

    psa_key_attributes_t attributes = PSA_KEY_ATTRIBUTES_INIT;
    psa_set_key_type(&attributes, PSA_KEY_TYPE_ECC_KEY_PAIR(PSA_ECC_FAMILY_SECP_R1));
    psa_set_key_bits(&attributes, 256);
    psa_set_key_usage_flags(&attributes, PSA_KEY_USAGE_SIGN_HASH);
    psa_set_key_algorithm(&attributes, PSA_ALG_ECDSA(PSA_ALG_SHA_256));
    int ret = psa_generate_key(&attributes, &certificate->key);
    psa_reset_key_attributes(&attributes);
    if (ret == 0) {
        ret = mbedtls_pk_wrap_psa(&certificate->pk, certificate->key);
    }

    /* A positive serial number (RFC 5280 section 4.1.2.2) of 16 bytes, with 126 random bits:
     * the top bit is clear for the sign, and the next set so that it always takes 16 bytes. */
    uint8_t serial[16];
    if (ret == 0) {
        ret = psa_generate_random(serial, sizeof(serial));
        serial[0] = (uint8_t) ((serial[0] & 0x7F) | 0x40);
    }
    uint8_t der[1024];
    size_t length = 0;
    if (ret == 0) {
        mbedtls_x509write_cert writer;
        mbedtls_x509write_crt_init(&writer);
        mbedtls_x509write_crt_set_version(&writer, MBEDTLS_X509_CRT_VERSION_3);
        mbedtls_x509write_crt_set_md_alg(&writer, MBEDTLS_MD_SHA256);
        mbedtls_x509write_crt_set_subject_key(&writer, &certificate->pk);
        mbedtls_x509write_crt_set_issuer_key(&writer, &certificate->pk);
        ret = mbedtls_x509write_crt_set_serial_raw(&writer, serial, sizeof(serial));
        if (ret == 0) {
            ret = mbedtls_x509write_crt_set_subject_name(&writer, "CN=WebRTC");
        }
        if (ret == 0) {
            ret = mbedtls_x509write_crt_set_issuer_name(&writer, "CN=WebRTC");
        }
        if (ret == 0) {
            ret = mbedtls_x509write_crt_set_validity(&writer, "20000101000000", "20991231235959");
        }
        if (ret == 0) {
            /* Written at the end of the buffer. */
            ret = mbedtls_x509write_crt_der(&writer, der, sizeof(der));
            if (ret > 0) {
                length = (size_t) ret;
                ret = 0;
            }
        }
        mbedtls_x509write_crt_free(&writer);
    }
    if (ret == 0) {
        ret = mbedtls_x509_crt_parse_der(&certificate->crt, der + sizeof(der) - length, length);
    }
    if (ret == 0) {
        size_t hashed = 0;
        ret = psa_hash_compute(PSA_ALG_SHA_256, certificate->crt.raw.p, certificate->crt.raw.len,
                               certificate->fingerprint, FINGERPRINT, &hashed);
    }
    if (ret != 0) {
        duydas_certificate_free(certificate);
        return ret;
    }
    *out = certificate;
    return 0;
}

const uint8_t *duydas_certificate_der(const duydas_certificate *certificate, size_t *length)
{
    *length = certificate->crt.raw.len;
    return certificate->crt.raw.p;
}

const uint8_t *duydas_certificate_fingerprint(const duydas_certificate *certificate)
{
    return certificate->fingerprint;
}

/* Mbed TLS verifies only with a trust anchor or this callback, and there is no anchor: the
 * peer's certificate is taken by its fingerprint, in check_fingerprint. So it finds none, and
 * the chain is left untrusted for that to decide. */
static int no_authority(void *context, mbedtls_x509_crt const *child,
                        mbedtls_x509_crt **candidates)
{
    (void) context;
    (void) child;
    *candidates = NULL;
    return 0;
}

/* Called for each certificate of the chain Mbed TLS built, with its flags. The peer's own, at
 * depth 0, is trusted if its SHA-256 is the fingerprint signalled; nothing else is. */
static int check_fingerprint(void *context, mbedtls_x509_crt *certificate, int depth,
                             uint32_t *flags)
{
    duydas_dtls *dtls = context;
    if (depth != 0) {
        *flags |= MBEDTLS_X509_BADCERT_OTHER;
        dtls->mismatch = 1;
        return 0;
    }
    uint8_t fingerprint[FINGERPRINT];
    size_t hashed = 0;
    psa_status_t status = psa_hash_compute(PSA_ALG_SHA_256, certificate->raw.p,
                                           certificate->raw.len, fingerprint, FINGERPRINT,
                                           &hashed);
    if (status != PSA_SUCCESS) {
        return status;
    }
    if (mbedtls_ct_memcmp(fingerprint, dtls->expected, FINGERPRINT) == 0) {
        *flags = 0;
    } else {
        *flags |= MBEDTLS_X509_BADCERT_NOT_TRUSTED;
        dtls->mismatch = 1;
    }
    return 0;
}

static int send_datagram(void *context, const unsigned char *data, size_t length)
{
    duydas_dtls *dtls = context;
    if (length > 0 && data[0] == MBEDTLS_SSL_MSG_HANDSHAKE) {
        dtls->answered = 1;
    }
    if (length <= dtls->mtu && dtls->queued + 2 + length <= QUEUE) {
        dtls->queue[dtls->queued] = (uint8_t) (length >> 8);
        dtls->queue[dtls->queued + 1] = (uint8_t) length;
        memcpy(dtls->queue + dtls->queued + 2, data, length);
        dtls->queued += 2 + length;
    }
    return (int) length;
}

/* The datagram in hand, once. One longer than the library's buffer is dropped, as a socket
 * would cut it; so is an empty one, which the library would take for the end of a stream. */
static int receive_datagram(void *context, unsigned char *buffer, size_t length)
{
    duydas_dtls *dtls = context;
    const uint8_t *in = dtls->in;
    size_t in_length = dtls->in_length;
    dtls->in = NULL;
    dtls->in_length = 0;
    if (in == NULL || in_length == 0 || in_length > length) {
        return MBEDTLS_ERR_SSL_WANT_READ;
    }
    memcpy(buffer, in, in_length);
    return (int) in_length;
}

static void set_timer(void *context, uint32_t intermediate, uint32_t final)
{
    duydas_dtls *dtls = context;
    dtls->timer_set = final != 0;
    dtls->timer_settings++;
    dtls->timer_start = dtls->now;
    dtls->timer_intermediate = intermediate;
    dtls->timer_final = final;
}

/* As Mbed TLS reads a timer: -1 if cancelled, 2 past the final delay, 1 past the intermediate
 * one, 0 otherwise. */
static int get_timer(void *context)
{
    duydas_dtls *dtls = context;
    if (!dtls->timer_set) {
        return -1;
    }
    uint64_t elapsed = dtls->now - dtls->timer_start;
    if (elapsed >= dtls->timer_final) {
        return 2;
    }
    if (elapsed >= dtls->timer_intermediate) {
        return 1;
    }
    return 0;
}

/* RFC 5705's exporter with no context, for DTLS-SRTP's label: TLS 1.2's PRF, with SHA-256 as
 * the one cipher suite has it, of the master secret, the label and the client's random then the
 * server's. Apart, for a known-answer test. */
int duydas_dtls_srtp_exporter(const uint8_t *master, const uint8_t *client_random,
                              const uint8_t *server_random, uint8_t *out, size_t length)
{
    uint8_t randoms[2 * RANDOM];
    memcpy(randoms, client_random, RANDOM);
    memcpy(randoms + RANDOM, server_random, RANDOM);
    return mbedtls_ssl_tls_prf(MBEDTLS_SSL_TLS_PRF_SHA256, master, MASTER_SECRET, LABEL, randoms,
                               sizeof(randoms), out, length);
}

/* Mbed TLS's own exporter, mbedtls_ssl_export_keying_material, reads ssl->transform, which a
 * DTLS server leaves null after its handshake until data comes (it keeps the handshake's
 * transform to send its last flight again). It crashes there. So the exporter is computed
 * here, from what the library gives this callback. */
static void keep_master_secret(void *context, mbedtls_ssl_key_export_type type,
                               const unsigned char *secret, size_t secret_length,
                               const unsigned char client_random[RANDOM],
                               const unsigned char server_random[RANDOM],
                               mbedtls_tls_prf_types prf)
{
    duydas_dtls *dtls = context;
    if (type != MBEDTLS_SSL_KEY_EXPORT_TLS12_MASTER_SECRET || secret_length != MASTER_SECRET
        || prf != MBEDTLS_SSL_TLS_PRF_SHA256) {
        return;
    }
    memcpy(dtls->master, secret, MASTER_SECRET);
    memcpy(dtls->client_random, client_random, RANDOM);
    memcpy(dtls->server_random, server_random, RANDOM);
    dtls->have_master = 1;
}

static void forget_master_secret(duydas_dtls *dtls)
{
    mbedtls_platform_zeroize(dtls->master, sizeof(dtls->master));
    dtls->have_master = 0;
}

static void fail(duydas_dtls *dtls, int code)
{
    forget_master_secret(dtls);
    dtls->state = FAILED;
    dtls->code = code;
    if (dtls->mismatch) {
        dtls->reason = FINGERPRINT_MISMATCH;
    } else if (code == MBEDTLS_ERR_SSL_TIMEOUT) {
        dtls->reason = TIMEOUT;
    } else if (code == MBEDTLS_ERR_SSL_FATAL_ALERT_MESSAGE) {
        dtls->reason = ALERT;
    } else {
        dtls->reason = OTHER;
    }
}

/* SRTP must have been agreed, on our one profile and without an MKI (RFC 8827 section 6.5). */
static int srtp_agreed(const duydas_dtls *dtls)
{
    mbedtls_dtls_srtp_info info;
    mbedtls_ssl_get_dtls_srtp_negotiation_result(&dtls->ssl, &info);
    return info.MBEDTLS_PRIVATE(chosen_dtls_srtp_profile) == MBEDTLS_TLS_SRTP_AES128_CM_HMAC_SHA1_80
           && info.MBEDTLS_PRIVATE(mki_len) == 0;
}

/* Runs the session as far as what it has been given takes it. */
static void step(duydas_dtls *dtls)
{
    if (dtls->state == HANDSHAKING) {
        int ret = mbedtls_ssl_handshake(&dtls->ssl);
        if (ret == 0) {
            if (srtp_agreed(dtls)) {
                dtls->state = CONNECTED;
            } else {
                mbedtls_ssl_send_alert_message(&dtls->ssl, MBEDTLS_SSL_ALERT_LEVEL_FATAL,
                                               MBEDTLS_SSL_ALERT_MSG_HANDSHAKE_FAILURE);
                fail(dtls, 0);
                dtls->reason = NO_SRTP;
                return;
            }
        } else if (ret != MBEDTLS_ERR_SSL_WANT_READ && ret != MBEDTLS_ERR_SSL_WANT_WRITE) {
            /* Waiting for a ClientHello, the library fails on any datagram that is not one, or on
             * one it cannot take, with an alert, for a server that serves many clients to start
             * over. This one serves one peer, and anyone can send it a datagram: it drops the
             * alert, starts over and keeps waiting, as RFC 6347 section 4.1.2.7 would have the
             * datagram dropped. Only a server that has not answered is there, so nothing agreed
             * is lost. */
            if (dtls->server && !dtls->answered) {
                dtls->queued = 0;
                ret = mbedtls_ssl_session_reset(&dtls->ssl);
                if (ret == 0) {
                    return;
                }
            }
            fail(dtls, ret);
            return;
        }
    }
    /* After the handshake, records still come: the peer's last flight again, if our answer to
     * it was lost, which the library answers by sending its own again; an alert; or data, which
     * nothing here sends, and which is dropped. */
    while (dtls->state == CONNECTED) {
        unsigned char data[256];
        int ret = mbedtls_ssl_read(&dtls->ssl, data, sizeof(data));
        if (ret > 0) {
            continue;
        }
        if (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE) {
            break;
        }
        if (ret == 0) {
            /* An empty record, which only the peer can send: nothing to take. */
            continue;
        }
        if (ret == MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY) {
            forget_master_secret(dtls);
            dtls->state = CLOSED;
            break;
        }
        fail(dtls, ret);
    }
}

/* A session. Its datagrams are at most mtu bytes; the handshake's messages are cut to fit. */
int duydas_dtls_new(int server, const duydas_certificate *certificate,
                    const uint8_t *fingerprint, uint16_t mtu, uint64_t now, duydas_dtls **out)
{
    *out = NULL;
    duydas_dtls *dtls = calloc(1, sizeof(*dtls));
    if (dtls == NULL) {
        return PSA_ERROR_INSUFFICIENT_MEMORY;
    }
    memcpy(dtls->expected, fingerprint, FINGERPRINT);
    dtls->mtu = mtu;
    dtls->server = server != 0;
    dtls->give_up = now + GIVE_UP;
    dtls->now = now;
    mbedtls_ssl_config_init(&dtls->conf);
    mbedtls_ssl_init(&dtls->ssl);

    mbedtls_ssl_config *conf = &dtls->conf;
    int ret = mbedtls_ssl_config_defaults(conf,
                                          server ? MBEDTLS_SSL_IS_SERVER : MBEDTLS_SSL_IS_CLIENT,
                                          MBEDTLS_SSL_TRANSPORT_DATAGRAM,
                                          MBEDTLS_SSL_PRESET_DEFAULT);
    if (ret == 0) {
        mbedtls_ssl_conf_ciphersuites(conf, SUITES);
        mbedtls_ssl_conf_groups(conf, GROUPS);
        mbedtls_ssl_conf_sig_algs(conf, SIGNATURES);
        mbedtls_ssl_conf_authmode(conf, MBEDTLS_SSL_VERIFY_REQUIRED);
        mbedtls_ssl_conf_ca_cb(conf, no_authority, NULL);
        mbedtls_ssl_conf_verify(conf, check_fingerprint, dtls);
        mbedtls_ssl_conf_handshake_timeout(conf, FIRST_TIMEOUT, LAST_TIMEOUT);
        mbedtls_ssl_conf_srtp_mki_value_supported(conf, MBEDTLS_SSL_DTLS_SRTP_MKI_UNSUPPORTED);
        if (server) {
            /* No HelloVerifyRequest: the SFU takes DTLS only from the path ICE checked. */
            mbedtls_ssl_conf_dtls_cookies(conf, NULL, NULL, NULL);
        }
        /* The library keeps these pointers and only reads through them; the certificate
         * outlives the session (Rust holds it). */
        ret = mbedtls_ssl_conf_own_cert(conf, (mbedtls_x509_crt *) &certificate->crt,
                                        (mbedtls_pk_context *) &certificate->pk);
    }
    if (ret == 0) {
        ret = mbedtls_ssl_conf_dtls_srtp_protection_profiles(conf, PROFILES);
    }
    if (ret == 0) {
        ret = mbedtls_ssl_setup(&dtls->ssl, conf);
    }
    if (ret == 0 && !server) {
        /* The peer is named by its fingerprint, not by a host name. */
        ret = mbedtls_ssl_set_hostname(&dtls->ssl, NULL);
    }
    if (ret != 0) {
        mbedtls_ssl_free(&dtls->ssl);
        mbedtls_ssl_config_free(&dtls->conf);
        free(dtls);
        return ret;
    }
    mbedtls_ssl_set_bio(&dtls->ssl, dtls, send_datagram, receive_datagram, NULL);
    mbedtls_ssl_set_timer_cb(&dtls->ssl, dtls, set_timer, get_timer);
    mbedtls_ssl_set_mtu(&dtls->ssl, mtu);
    mbedtls_ssl_set_export_keys_cb(&dtls->ssl, keep_master_secret, dtls);
    /* A client says hello at once; a server waits for it. */
    step(dtls);
    *out = dtls;
    return 0;
}

void duydas_dtls_free(duydas_dtls *dtls)
{
    if (dtls == NULL) {
        return;
    }
    mbedtls_ssl_free(&dtls->ssl);
    mbedtls_ssl_config_free(&dtls->conf);
    mbedtls_platform_zeroize(dtls, sizeof(*dtls));
    free(dtls);
}

/* A server that has not answered a ClientHello has no timer of the library's. */
static int waiting_for_hello(const duydas_dtls *dtls)
{
    return dtls->state == HANDSHAKING && dtls->server && !dtls->answered;
}

void duydas_dtls_receive(duydas_dtls *dtls, uint64_t now, const uint8_t *data, size_t length)
{
    if (now > dtls->now) {
        dtls->now = now;
    }
    if (dtls->state == FAILED || dtls->state == CLOSED) {
        return;
    }
    /* A datagram handed in after the timer's deadline, before the timeout was handled, came
     * while the session waited for it. The library would fire the timer first, and then not read
     * the datagram at all, or at the last deadline fail with the answer in hand. So it is taken
     * just before the deadline; if it does not stop the timer, the caller's timeout fires it
     * after. A timer the step sets for its own answer runs from the real time. */
    uint64_t later = dtls->now;
    uint32_t settings = dtls->timer_settings;
    if (dtls->state == HANDSHAKING && get_timer(dtls) == 2) {
        dtls->now = dtls->timer_start + dtls->timer_final - 1;
    }
    dtls->in = data;
    dtls->in_length = length;
    step(dtls);
    dtls->in = NULL;
    dtls->in_length = 0;
    if (later > dtls->now) {
        dtls->now = later;
        if (dtls->timer_settings != settings) {
            dtls->timer_start = later;
        }
    }
}

void duydas_dtls_timeout(duydas_dtls *dtls, uint64_t now)
{
    if (now > dtls->now) {
        dtls->now = now;
    }
    if (waiting_for_hello(dtls)) {
        if (dtls->now >= dtls->give_up) {
            fail(dtls, MBEDTLS_ERR_SSL_TIMEOUT);
        }
    } else if (dtls->state == HANDSHAKING && get_timer(dtls) == 2) {
        step(dtls);
    }
}

/* When the timer next fires, or -1 if it is not running. Only a handshake has one: the library
 * does not stop it when the session fails or closes. */
int64_t duydas_dtls_deadline(const duydas_dtls *dtls)
{
    if (waiting_for_hello(dtls)) {
        return (int64_t) dtls->give_up;
    }
    if (dtls->state != HANDSHAKING || !dtls->timer_set) {
        return -1;
    }
    return (int64_t) (dtls->timer_start + dtls->timer_final);
}

/* The next datagram to send, copied into buffer: 1 and its length, or 0 if there is none. */
int duydas_dtls_transmit(duydas_dtls *dtls, uint8_t *buffer, size_t size, size_t *length)
{
    *length = 0;
    if (dtls->queued == 0) {
        return 0;
    }
    size_t next = ((size_t) dtls->queue[0] << 8) | dtls->queue[1];
    if (next > size) {
        return PSA_ERROR_BUFFER_TOO_SMALL;
    }
    memcpy(buffer, dtls->queue + 2, next);
    dtls->queued -= 2 + next;
    memmove(dtls->queue, dtls->queue + 2 + next, dtls->queued);
    *length = next;
    return 1;
}

void duydas_dtls_state(const duydas_dtls *dtls, int *state, int *reason, int *code)
{
    *state = dtls->state;
    *reason = dtls->reason;
    *code = dtls->code;
}

/* The SRTP keying material, once connected (RFC 5764 section 4.2): the client's master key, the
 * server's, the client's master salt, the server's. */
int duydas_dtls_keying_material(duydas_dtls *dtls, uint8_t *material, size_t length)
{
    if (dtls->state != CONNECTED || !dtls->have_master || length != KEYING_MATERIAL) {
        return PSA_ERROR_BAD_STATE;
    }
    return duydas_dtls_srtp_exporter(dtls->master, dtls->client_random, dtls->server_random,
                                     material, length);
}

/* The randoms the exporter uses, client's then server's, for a test to check against the hellos
 * on the wire. Both went in the clear. */
void duydas_dtls_randoms(const duydas_dtls *dtls, uint8_t *client_random, uint8_t *server_random)
{
    memcpy(client_random, dtls->client_random, RANDOM);
    memcpy(server_random, dtls->server_random, RANDOM);
}

/* Ends the session with close_notify. */
void duydas_dtls_close(duydas_dtls *dtls, uint64_t now)
{
    if (now > dtls->now) {
        dtls->now = now;
    }
    if (dtls->state == CONNECTED) {
        mbedtls_ssl_close_notify(&dtls->ssl);
        dtls->state = CLOSED;
    } else if (dtls->state == HANDSHAKING) {
        dtls->state = CLOSED;
    }
    forget_master_secret(dtls);
}
