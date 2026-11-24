/* Container-only: symbols newer than Debian bookworm's system libs. The
   socket suites never call these; they only let the test binary link. */
#include <stddef.h>

int zip_file_is_seekable(void *f) { (void)f; return 0; }

int PQclosePrepared(void *c, const char *n) { (void)c; (void)n; return 0; }
int PQclosePortal(void *c, const char *n) { (void)c; (void)n; return 0; }
int PQchangePassword(void *c, const char *u, const char *p) { (void)c; (void)u; (void)p; return 1; }
int PQsetChunkedRowsMode(void *r, int n) { (void)r; (void)n; return 0; }
int PQsocketPoll(void *s, int a, int b, long long t) { (void)s; (void)a; (void)b; (void)t; return 0; }

unsigned long mysql_real_escape_string_quote(void *m, char *to, const char *from,
                                             unsigned long len, char q) {
  (void)m; (void)from; (void)q;
  if (to) to[0] = 0;
  return len;
}

int crypto_aead_aegis256_keygen(unsigned char *k) { (void)k; return 0; }
int crypto_aead_aegis256_encrypt(unsigned char *c, unsigned long long *clen,
                                 const unsigned char *m, unsigned long long mlen,
                                 const unsigned char *ad, unsigned long long adlen,
                                 const unsigned char *nsec, const unsigned char *npub,
                                 const unsigned char *k) {
  (void)c; (void)clen; (void)m; (void)mlen; (void)ad; (void)adlen;
  (void)nsec; (void)npub; (void)k; return 0;
}
int crypto_aead_aegis256_decrypt(unsigned char *m, unsigned long long *mlen,
                                 unsigned char *nsec, const unsigned char *c,
                                 unsigned long long clen, const unsigned char *ad,
                                 unsigned long long adlen, const unsigned char *npub,
                                 const unsigned char *k) {
  (void)m; (void)mlen; (void)nsec; (void)c; (void)clen; (void)ad; (void)adlen;
  (void)npub; (void)k; return 0;
}
int crypto_aead_aegis128l_keygen(unsigned char *k) { (void)k; return 0; }
int crypto_aead_aegis128l_encrypt(unsigned char *c, unsigned long long *clen,
                                  const unsigned char *m, unsigned long long mlen,
                                  const unsigned char *ad, unsigned long long adlen,
                                  const unsigned char *nsec, const unsigned char *npub,
                                  const unsigned char *k) {
  (void)c; (void)clen; (void)m; (void)mlen; (void)ad; (void)adlen;
  (void)nsec; (void)npub; (void)k; return 0;
}
int crypto_aead_aegis128l_decrypt(unsigned char *m, unsigned long long *mlen,
                                  unsigned char *nsec, const unsigned char *c,
                                  unsigned long long clen, const unsigned char *ad,
                                  unsigned long long adlen, const unsigned char *npub,
                                  const unsigned char *k) {
  (void)m; (void)mlen; (void)nsec; (void)c; (void)clen; (void)ad; (void)adlen;
  (void)npub; (void)k; return 0;
}

int sqlite3_stmt_explain(void *s, int m) { (void)s; (void)m; return 0; }
