#include <zip.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
int main(void) {
    const char *f = "p3.zip";
    remove(f);
    int err = 0;
    zip_t *za = zip_open(f, ZIP_CREATE | ZIP_TRUNCATE, &err);
    char *data = malloc(100001);
    memset(data, 'x', 100000);
    zip_source_t *s = zip_source_buffer(za, data, 100000, 0);
    zip_file_add(za, "a.txt", s, ZIP_FL_OVERWRITE);
    printf("close write=%d\n", zip_close(za));
    za = zip_open(f, ZIP_RDONLY, &err);
    zip_file_t *zf = zip_fopen(za, "a.txt", 0);
    char buf[1001];
    printf("read=%lld\n", (long long)zip_fread(zf, buf, 10));
    printf("seekable=%d\n", zip_file_is_seekable(zf));
    printf("close read=%d\n", zip_close(za));
    long long total = 0;
    for (int i = 0; i < 6; i++) {
        long long n = zip_fread(zf, buf, 1000);
        zip_error_t *fe = zip_file_get_error(zf);
        printf("iter %d n=%lld err=%s code=%d\n", i, n, zip_error_strerror(fe), zip_error_code_zip(fe));
        if (n > 0) total += n; else break;
    }
    printf("total=%lld fclose=%d\n", total, zip_fclose(zf));
    free(data);
    remove(f);
    return 0;
}
