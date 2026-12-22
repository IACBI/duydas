/*
 * The calls duydas_sys::crypto makes into TF-PSA-Crypto (ADR 0049).
 *
 * PSA's key attributes and operations are structures whose layout is the library's own, set up
 * by inline functions and macros that Rust cannot call. These functions take and return only
 * integers, pointers and lengths, so the Rust side never needs to know a structure's layout or
 * an algorithm's encoding. Each returns PSA's status.
 */
#include <stddef.h>
#include <stdint.h>

#include <mbedtls/build_info.h>
#include <mbedtls/threading.h>
#include <psa/crypto.h>

/* Declares the library's own global locks. */
#include "threading_internal.h"

/* If the build named another configuration, or none, the release's own would build quietly: it
 * has no threads, and enables nearly everything. */
#if !defined(DUYDAS_CRYPTO_CONFIG_H) || !defined(DUYDAS_TLS_CONFIG_H)
#error "the configuration in crates/duydas-sys/crypto is not the one being built"
#endif
#if !defined(MBEDTLS_THREADING_C)
#error "the library must lock: it is called from several threads"
#endif

/* Rust holds key ids as u32. */
_Static_assert(sizeof(psa_key_id_t) == sizeof(uint32_t), "a key id is 32 bits");
_Static_assert(sizeof(mbedtls_svc_key_id_t) == sizeof(uint32_t), "a key id is 32 bits");

#if defined(MBEDTLS_THREADING_ALT)
#include <windows.h>

/* threading_alt.h keeps Windows's headers out of the library's: its types are one pointer each,
 * as SRWLOCK and CONDITION_VARIABLE are, and zeroed as their initializers leave them. */
_Static_assert(sizeof(SRWLOCK) == sizeof(void *), "SRWLOCK is one pointer");
_Static_assert(sizeof(CONDITION_VARIABLE) == sizeof(void *), "CONDITION_VARIABLE is one pointer");

static PSRWLOCK srw(mbedtls_platform_mutex_t *mutex)
{
    return (PSRWLOCK) &mutex->lock;
}

static PCONDITION_VARIABLE condition(mbedtls_platform_condition_variable_t *variable)
{
    return (PCONDITION_VARIABLE) &variable->condition;
}

static int mutex_init(mbedtls_platform_mutex_t *mutex)
{
    InitializeSRWLock(srw(mutex));
    return 0;
}

/* An SRW lock holds no resources. */
static void mutex_destroy(mbedtls_platform_mutex_t *mutex)
{
    (void) mutex;
}

static int mutex_lock(mbedtls_platform_mutex_t *mutex)
{
    AcquireSRWLockExclusive(srw(mutex));
    return 0;
}

static int mutex_unlock(mbedtls_platform_mutex_t *mutex)
{
    ReleaseSRWLockExclusive(srw(mutex));
    return 0;
}

static int condition_init(mbedtls_platform_condition_variable_t *variable)
{
    InitializeConditionVariable(condition(variable));
    return 0;
}

/* Nor does a condition variable. */
static void condition_destroy(mbedtls_platform_condition_variable_t *variable)
{
    (void) variable;
}

static int condition_signal(mbedtls_platform_condition_variable_t *variable)
{
    WakeConditionVariable(condition(variable));
    return 0;
}

static int condition_broadcast(mbedtls_platform_condition_variable_t *variable)
{
    WakeAllConditionVariable(condition(variable));
    return 0;
}

static int condition_wait(mbedtls_platform_condition_variable_t *variable,
                          mbedtls_platform_mutex_t *mutex)
{
    if (!SleepConditionVariableSRW(condition(variable), srw(mutex), INFINITE, 0)) {
        return MBEDTLS_ERR_THREADING_USAGE_ERROR;
    }
    return 0;
}
#endif

/* Called once, before anything else (Rust guards it). The locks are never torn down: the library
 * lives as long as the process. */
void duydas_threading_init(void)
{
#if defined(MBEDTLS_THREADING_ALT)
    mbedtls_threading_set_alt(mutex_init, mutex_destroy, mutex_lock, mutex_unlock,
                              condition_init, condition_destroy, condition_signal,
                              condition_broadcast, condition_wait);
#endif
}

/* After duydas_threading_init, until it succeeds: a failure (no entropy yet, say) leaves the
 * library as it was, and the next call starts again. */
psa_status_t duydas_crypto_init(void)
{
    return psa_crypto_init();
}

const char *duydas_mbedtls_version(void)
{
    return MBEDTLS_VERSION_STRING_FULL;
}

/* mbedtls_psa_get_stats reads the key slots' states without locking, which the library allows
 * only under its key-slot lock (threading_internal.h): other threads change them as they import
 * and destroy keys. */
psa_status_t duydas_keys_in_use(size_t *count)
{
    if (mbedtls_mutex_lock(&mbedtls_threading_key_slot_mutex) != 0) {
        return PSA_ERROR_BAD_STATE;
    }
    mbedtls_psa_stats_t stats;
    mbedtls_psa_get_stats(&stats);
    if (mbedtls_mutex_unlock(&mbedtls_threading_key_slot_mutex) != 0) {
        return PSA_ERROR_BAD_STATE;
    }
    *count = stats.MBEDTLS_PRIVATE(volatile_slots);
    return PSA_SUCCESS;
}

/* The shortest HMAC-SHA-1 tag a key accepts: SRTP's 32-bit tag (RFC 3711). */
#define SHORTEST_TAG 4

static psa_status_t import(psa_key_type_t type, psa_algorithm_t algorithm,
                           psa_key_usage_t usage, const uint8_t *key, size_t key_length,
                           psa_key_id_t *id)
{
    psa_key_attributes_t attributes = PSA_KEY_ATTRIBUTES_INIT;
    psa_set_key_type(&attributes, type);
    psa_set_key_algorithm(&attributes, algorithm);
    psa_set_key_usage_flags(&attributes, usage);
    psa_status_t status = psa_import_key(&attributes, key, key_length, id);
    psa_reset_key_attributes(&attributes);
    return status;
}

psa_status_t duydas_import_hmac_sha1(const uint8_t *key, size_t key_length, psa_key_id_t *id)
{
    return import(PSA_KEY_TYPE_HMAC,
                  PSA_ALG_AT_LEAST_THIS_LENGTH_MAC(PSA_ALG_HMAC(PSA_ALG_SHA_1), SHORTEST_TAG),
                  PSA_KEY_USAGE_SIGN_MESSAGE | PSA_KEY_USAGE_VERIFY_MESSAGE, key, key_length, id);
}

psa_status_t duydas_import_hmac_sha256(const uint8_t *key, size_t key_length, psa_key_id_t *id)
{
    return import(PSA_KEY_TYPE_HMAC, PSA_ALG_HMAC(PSA_ALG_SHA_256),
                  PSA_KEY_USAGE_SIGN_MESSAGE | PSA_KEY_USAGE_VERIFY_MESSAGE, key, key_length, id);
}

psa_status_t duydas_import_aes_ctr(const uint8_t *key, size_t key_length, psa_key_id_t *id)
{
    return import(PSA_KEY_TYPE_AES, PSA_ALG_CTR, PSA_KEY_USAGE_ENCRYPT, key, key_length, id);
}

psa_status_t duydas_import_aes_gcm(const uint8_t *key, size_t key_length, psa_key_id_t *id)
{
    return import(PSA_KEY_TYPE_AES, PSA_ALG_GCM, PSA_KEY_USAGE_ENCRYPT | PSA_KEY_USAGE_DECRYPT,
                  key, key_length, id);
}

psa_status_t duydas_destroy_key(psa_key_id_t id)
{
    return psa_destroy_key(id);
}

psa_status_t duydas_random(uint8_t *output, size_t length)
{
    return psa_generate_random(output, length);
}

/* The full tag, or one cut to its first tag_length bytes. */
static psa_algorithm_t hmac_sha1(size_t tag_length)
{
    psa_algorithm_t full = PSA_ALG_HMAC(PSA_ALG_SHA_1);
    if (tag_length == PSA_HASH_LENGTH(PSA_ALG_SHA_1)) {
        return full;
    }
    return PSA_ALG_TRUNCATED_MAC(full, tag_length);
}

/* The tag of the parts, one after the other, as though they were one message. */
static psa_status_t sign(psa_key_id_t id, psa_algorithm_t algorithm, const uint8_t *const *parts,
                         const size_t *lengths, size_t count, uint8_t *tag, size_t tag_length)
{
    psa_mac_operation_t operation = PSA_MAC_OPERATION_INIT;
    psa_status_t status = psa_mac_sign_setup(&operation, id, algorithm);
    for (size_t i = 0; status == PSA_SUCCESS && i < count; i++) {
        status = psa_mac_update(&operation, parts[i], lengths[i]);
    }
    size_t written = 0;
    if (status == PSA_SUCCESS) {
        status = psa_mac_sign_finish(&operation, tag, tag_length, &written);
    }
    if (status == PSA_SUCCESS && written != tag_length) {
        status = PSA_ERROR_CORRUPTION_DETECTED;
    }
    psa_mac_abort(&operation);
    return status;
}

/* PSA_SUCCESS if the tag is the parts' tag, compared in constant time; PSA_ERROR_INVALID_SIGNATURE
 * if not. */
static psa_status_t verify(psa_key_id_t id, psa_algorithm_t algorithm, const uint8_t *const *parts,
                           const size_t *lengths, size_t count, const uint8_t *tag,
                           size_t tag_length)
{
    psa_mac_operation_t operation = PSA_MAC_OPERATION_INIT;
    psa_status_t status = psa_mac_verify_setup(&operation, id, algorithm);
    for (size_t i = 0; status == PSA_SUCCESS && i < count; i++) {
        status = psa_mac_update(&operation, parts[i], lengths[i]);
    }
    if (status == PSA_SUCCESS) {
        status = psa_mac_verify_finish(&operation, tag, tag_length);
    }
    psa_mac_abort(&operation);
    return status;
}

psa_status_t duydas_hmac_sha1_sign(psa_key_id_t id, const uint8_t *const *parts,
                                   const size_t *lengths, size_t count, uint8_t *tag,
                                   size_t tag_length)
{
    return sign(id, hmac_sha1(tag_length), parts, lengths, count, tag, tag_length);
}

psa_status_t duydas_hmac_sha1_verify(psa_key_id_t id, const uint8_t *const *parts,
                                     const size_t *lengths, size_t count, const uint8_t *tag,
                                     size_t tag_length)
{
    return verify(id, hmac_sha1(tag_length), parts, lengths, count, tag, tag_length);
}

/* Whole tags only, of 32 bytes. */
psa_status_t duydas_hmac_sha256_sign(psa_key_id_t id, const uint8_t *const *parts,
                                     const size_t *lengths, size_t count, uint8_t *tag,
                                     size_t tag_length)
{
    return sign(id, PSA_ALG_HMAC(PSA_ALG_SHA_256), parts, lengths, count, tag, tag_length);
}

psa_status_t duydas_hmac_sha256_verify(psa_key_id_t id, const uint8_t *const *parts,
                                       const size_t *lengths, size_t count, const uint8_t *tag,
                                       size_t tag_length)
{
    return verify(id, PSA_ALG_HMAC(PSA_ALG_SHA_256), parts, lengths, count, tag, tag_length);
}

static psa_status_t hash_of(psa_algorithm_t algorithm, const uint8_t *message, size_t length,
                            uint8_t *hash, size_t hash_size)
{
    size_t written = 0;
    psa_status_t status = psa_hash_compute(algorithm, message, length, hash, hash_size, &written);
    if (status == PSA_SUCCESS && written != hash_size) {
        status = PSA_ERROR_CORRUPTION_DETECTED;
    }
    return status;
}

/* The message's SHA-1 hash, of 20 bytes. */
psa_status_t duydas_sha1(const uint8_t *message, size_t length, uint8_t *hash, size_t hash_size)
{
    return hash_of(PSA_ALG_SHA_1, message, length, hash, hash_size);
}

/* The message's SHA-256 hash, of 32 bytes. */
psa_status_t duydas_sha256(const uint8_t *message, size_t length, uint8_t *hash, size_t hash_size)
{
    return hash_of(PSA_ALG_SHA_256, message, length, hash, hash_size);
}

/* PBKDF2 with HMAC-SHA-256 (RFC 8018 section 5.2). */
psa_status_t duydas_pbkdf2_sha256(const uint8_t *password, size_t password_length,
                                  const uint8_t *salt, size_t salt_length, uint32_t iterations,
                                  uint8_t *output, size_t output_length)
{
    psa_key_derivation_operation_t operation = PSA_KEY_DERIVATION_OPERATION_INIT;
    psa_status_t status =
        psa_key_derivation_setup(&operation, PSA_ALG_PBKDF2_HMAC(PSA_ALG_SHA_256));
    if (status == PSA_SUCCESS) {
        status = psa_key_derivation_input_integer(&operation, PSA_KEY_DERIVATION_INPUT_COST,
                                                  iterations);
    }
    if (status == PSA_SUCCESS) {
        status = psa_key_derivation_input_bytes(&operation, PSA_KEY_DERIVATION_INPUT_SALT, salt,
                                                salt_length);
    }
    if (status == PSA_SUCCESS) {
        status = psa_key_derivation_input_bytes(&operation, PSA_KEY_DERIVATION_INPUT_PASSWORD,
                                                password, password_length);
    }
    if (status == PSA_SUCCESS) {
        status = psa_key_derivation_output_bytes(&operation, output, output_length);
    }
    psa_key_derivation_abort(&operation);
    return status;
}

/* AES in counter mode from a 16-byte initial counter block, which counts up as one big-endian
 * 128-bit number: the input and output are as long as each other. */
psa_status_t duydas_aes_ctr(psa_key_id_t id, const uint8_t *iv, const uint8_t *input,
                            uint8_t *output, size_t length)
{
    psa_cipher_operation_t operation = PSA_CIPHER_OPERATION_INIT;
    psa_status_t status = psa_cipher_encrypt_setup(&operation, id, PSA_ALG_CTR);
    if (status == PSA_SUCCESS) {
        status = psa_cipher_set_iv(&operation, iv, PSA_BLOCK_CIPHER_BLOCK_LENGTH(PSA_KEY_TYPE_AES));
    }
    size_t written = 0;
    if (status == PSA_SUCCESS) {
        status = psa_cipher_update(&operation, input, length, output, length, &written);
    }
    size_t finished = 0;
    if (status == PSA_SUCCESS) {
        status = psa_cipher_finish(&operation, output + written, length - written, &finished);
    }
    if (status == PSA_SUCCESS && written + finished != length) {
        status = PSA_ERROR_CORRUPTION_DETECTED;
    }
    psa_cipher_abort(&operation);
    return status;
}

/* AES-GCM with a 12-byte nonce and a 16-byte tag after the ciphertext. */
psa_status_t duydas_aes_gcm_seal(psa_key_id_t id, const uint8_t *nonce, const uint8_t *aad,
                                 size_t aad_length, const uint8_t *plaintext,
                                 size_t plaintext_length, uint8_t *output, size_t output_size,
                                 size_t *written)
{
    return psa_aead_encrypt(id, PSA_ALG_GCM, nonce, 12, aad, aad_length, plaintext,
                            plaintext_length, output, output_size, written);
}

psa_status_t duydas_aes_gcm_open(psa_key_id_t id, const uint8_t *nonce, const uint8_t *aad,
                                 size_t aad_length, const uint8_t *ciphertext,
                                 size_t ciphertext_length, uint8_t *output, size_t output_size,
                                 size_t *written)
{
    return psa_aead_decrypt(id, PSA_ALG_GCM, nonce, 12, aad, aad_length, ciphertext,
                            ciphertext_length, output, output_size, written);
}
