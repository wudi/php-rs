#include <zip.h>
#include <stdio.h>
int main(void) {
    const char *f = "p2.zip";
    remove(f);
    int err = 0;
    zip_t *za = zip_open(f, ZIP_CREATE | ZIP_TRUNCATE, &err);
    zip_source_t *s = zip_source_buffer(za, "hello world hello world", 23, 0);
    zip_file_add(za, "a.txt", s, ZIP_FL_OVERWRITE);
    printf("close write=%d\n", zip_close(za));
    za = zip_open(f, ZIP_RDONLY, &err);
    zip_file_t *zf = zip_fopen(za, "a.txt", 0);
    char buf[8];
    printf("read=%lld\n", (long long)zip_fread(zf, buf, 5));
    zip_discard(za);
    printf("discarded\n");
    char buf2[64];
    long long n = zip_fread(zf, buf2, 18);
    printf("after discard read=%lld\n", n);
    zip_error_t *fe = zip_file_get_error(zf);
    printf("file err=%s code=%d\n", zip_error_strerror(fe), zip_error_code_zip(fe));
    remove(f);
    return 0;
}
