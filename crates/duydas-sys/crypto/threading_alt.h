/*
 * The lock types Mbed TLS uses on Windows (MBEDTLS_THREADING_ALT, ADR 0049): a slim
 * reader/writer lock and a condition variable, each one pointer wide and valid when zeroed.
 * glue.c holds the functions that use them.
 */
#ifndef DUYDAS_THREADING_ALT_H
#define DUYDAS_THREADING_ALT_H

typedef struct {
    void *lock; /* SRWLOCK */
} mbedtls_platform_mutex_t;

typedef struct {
    void *condition; /* CONDITION_VARIABLE */
} mbedtls_platform_condition_variable_t;

#endif /* DUYDAS_THREADING_ALT_H */
