/*
 * Issues certificates for duydas_sys::crypto::issue: for tests and examples, so that no key has
 * to be in the repository. A program that does not call it does not get it linked in.
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include <mbedtls/build_info.h>
#include <mbedtls/oid.h>
#include <mbedtls/pk.h>
#include <mbedtls/platform_util.h>
#include <mbedtls/x509_crt.h>
#include <psa/crypto.h>

enum kind { AUTHORITY = 0, SERVER = 1, CLIENT = 2 };

static int describe(mbedtls_x509write_cert *writer, int kind, const char *name,
                    const uint8_t *address, size_t address_length)
{
    int ret = mbedtls_x509write_crt_set_basic_constraints(writer, kind == AUTHORITY, -1);
    if (ret == 0) {
        ret = mbedtls_x509write_crt_set_key_usage(
            writer, kind == AUTHORITY ? MBEDTLS_X509_KU_KEY_CERT_SIGN
                                      : MBEDTLS_X509_KU_DIGITAL_SIGNATURE);
    }
    if (ret != 0 || kind == AUTHORITY) {
        return ret;
    }
    mbedtls_asn1_sequence usage;
    memset(&usage, 0, sizeof(usage));
    usage.buf.tag = MBEDTLS_ASN1_OID;
    usage.buf.p = (unsigned char *) (kind == SERVER ? MBEDTLS_OID_SERVER_AUTH
                                                    : MBEDTLS_OID_CLIENT_AUTH);
    usage.buf.len = kind == SERVER ? MBEDTLS_OID_SIZE(MBEDTLS_OID_SERVER_AUTH)
                                   : MBEDTLS_OID_SIZE(MBEDTLS_OID_CLIENT_AUTH);
    ret = mbedtls_x509write_crt_set_ext_key_usage(writer, &usage);

    mbedtls_x509_san_list names[2];
    memset(names, 0, sizeof(names));
    size_t count = 0;
    if (name != NULL) {
        names[count].node.type = MBEDTLS_X509_SAN_DNS_NAME;
        names[count].node.san.unstructured_name.p = (unsigned char *) name;
        names[count].node.san.unstructured_name.len = strlen(name);
        count++;
    }
    if (address_length != 0) {
        names[count].node.type = MBEDTLS_X509_SAN_IP_ADDRESS;
        names[count].node.san.unstructured_name.p = (unsigned char *) address;
        names[count].node.san.unstructured_name.len = address_length;
        count++;
    }
    if (count == 2) {
        names[0].next = &names[1];
    }
    if (ret == 0 && count != 0) {
        ret = mbedtls_x509write_crt_set_subject_alternative_name(writer, names);
    }
    return ret;
}

/* A new key on P-256 or P-384, and a certificate for it, both in PEM with a NUL at the end. The
 * issuer's are too; without them, the certificate is signed with its own key. */
int duydas_issue(int bits, int kind, const char *subject, const char *name,
                 const uint8_t *address, size_t address_length, const char *from,
                 const char *until, const uint8_t *issuer, size_t issuer_length,
                 const uint8_t *issuer_key, size_t issuer_key_length, uint8_t *certificate,
                 size_t certificate_size, uint8_t *key, size_t key_size)
{
    mbedtls_pk_context own;
    mbedtls_pk_context signer;
    mbedtls_x509_crt above;
    mbedtls_x509write_cert writer;
    mbedtls_pk_init(&own);
    mbedtls_pk_init(&signer);
    mbedtls_x509_crt_init(&above);
    mbedtls_x509write_crt_init(&writer);

    psa_key_id_t id = PSA_KEY_ID_NULL;
    psa_key_attributes_t attributes = PSA_KEY_ATTRIBUTES_INIT;
    psa_set_key_type(&attributes, PSA_KEY_TYPE_ECC_KEY_PAIR(PSA_ECC_FAMILY_SECP_R1));
    psa_set_key_bits(&attributes, (size_t) bits);
    psa_set_key_usage_flags(&attributes, PSA_KEY_USAGE_SIGN_HASH | PSA_KEY_USAGE_EXPORT);
    psa_set_key_algorithm(&attributes, PSA_ALG_ECDSA(PSA_ALG_ANY_HASH));
    int ret = psa_generate_key(&attributes, &id);
    psa_reset_key_attributes(&attributes);
    if (ret == 0) {
        ret = mbedtls_pk_copy_from_psa(id, &own);
    }
    if (ret == 0 && issuer != NULL) {
        ret = mbedtls_x509_crt_parse(&above, issuer, issuer_length);
        if (ret == 0) {
            ret = mbedtls_pk_parse_key(&signer, issuer_key, issuer_key_length, NULL, 0);
        }
    }

    char issuer_name[256];
    uint8_t serial[16];
    if (ret == 0 && issuer != NULL) {
        ret = mbedtls_x509_dn_gets(issuer_name, sizeof(issuer_name), &above.subject);
        ret = ret < 0 ? ret : 0;
    }
    if (ret == 0) {
        ret = psa_generate_random(serial, sizeof(serial));
        serial[0] = (uint8_t) ((serial[0] & 0x7F) | 0x40);
    }
    if (ret == 0) {
        mbedtls_x509write_crt_set_version(&writer, MBEDTLS_X509_CRT_VERSION_3);
        mbedtls_x509write_crt_set_md_alg(&writer,
                                         bits == 384 ? MBEDTLS_MD_SHA384 : MBEDTLS_MD_SHA256);
        mbedtls_x509write_crt_set_subject_key(&writer, &own);
        mbedtls_x509write_crt_set_issuer_key(&writer, issuer != NULL ? &signer : &own);
        ret = mbedtls_x509write_crt_set_serial_raw(&writer, serial, sizeof(serial));
    }
    if (ret == 0) {
        ret = mbedtls_x509write_crt_set_subject_name(&writer, subject);
    }
    if (ret == 0) {
        ret = mbedtls_x509write_crt_set_issuer_name(&writer,
                                                    issuer != NULL ? issuer_name : subject);
    }
    if (ret == 0) {
        ret = mbedtls_x509write_crt_set_validity(&writer, from, until);
    }
    if (ret == 0) {
        ret = describe(&writer, kind, name, address, address_length);
    }
    if (ret == 0) {
        ret = mbedtls_x509write_crt_pem(&writer, certificate, certificate_size);
    }
    if (ret == 0) {
        ret = mbedtls_pk_write_key_pem(&own, key, key_size);
    }

    mbedtls_x509write_crt_free(&writer);
    mbedtls_x509_crt_free(&above);
    mbedtls_pk_free(&signer);
    mbedtls_pk_free(&own);
    psa_destroy_key(id);
    return ret;
}
