/*
 * The calls duydas_sys::crypto::password makes into libsodium's Argon2id (ADR 0068), and what
 * that part of libsodium takes from the rest, which is not vendored.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#include "argon2.h"
#include "core.h"
#include "private/implementations.h"
#include "randombytes.h"
#include "runtime.h"

/* glue.c: TF-PSA-Crypto's generator. */
int32_t duydas_random(uint8_t *output, size_t length);

/* libsodium has no way to report that there is no randomness, and ends the process too. hash()
 * draws its salt itself, and reports it. */
void randombytes_buf(void *const buf, const size_t size)
{
    if (duydas_random(buf, size) != 0) {
        abort();
    }
}

/* A call that breaks a function's rules, such as a hash that is longer than the function has. */
void sodium_misuse(void)
{
    abort();
}

/* What sodium_init does for this part. Called once, before the others (Rust guards it). */
void duydas_argon2_init(void)
{
    (void) _sodium_runtime_get_cpu_features();
    (void) _crypto_generichash_blake2b_pick_best_implementation();
    (void) _crypto_pwhash_argon2_pick_best_implementation();
}

/* These return 0, or one of libsodium's error codes. */

int32_t duydas_argon2id_hash(uint32_t passes, uint32_t memory_kib, const uint8_t *password,
                             size_t password_length, const uint8_t *salt, size_t salt_length,
                             size_t hash_length, char *encoded, size_t encoded_size)
{
    return argon2id_hash_encoded(passes, memory_kib, 1, password, password_length, salt,
                                 salt_length, hash_length, encoded, encoded_size);
}

int32_t duydas_argon2id_verify(const char *encoded, const uint8_t *password,
                               size_t password_length)
{
    return argon2id_verify(encoded, password, password_length);
}

int32_t duydas_argon2_mismatch(void)
{
    return ARGON2_VERIFY_MISMATCH;
}

int32_t duydas_argon2_no_memory(void)
{
    return ARGON2_MEMORY_ALLOCATION_ERROR;
}
