#include "filter.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t now_ns(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) exit(1);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static unsigned number(const char *s, unsigned limit)
{
    char *end;
    unsigned long n = strtoul(s, &end, 10);
    if (!*s || *end || n > limit) exit(2);
    return (unsigned)n;
}

int main(int argc, char **argv)
{
    if (argc != 6) return 2;
    unsigned w = number(argv[1], 2048), h = number(argv[2], 2048);
    unsigned k = number(argv[3], 2), warm = number(argv[4], 1000000);
    unsigned count = number(argv[5], 1000000);
    if (!w || !h || !count) return 2;
    void (*filters[])(const uint8_t *, uint8_t *, uint32_t, uint32_t) =
        {filter_gray, filter_blur, filter_edge};
    size_t len = w*h*3;
    uint8_t *src = malloc(len), *dst = malloc(len);
    if (!src || !dst || fread(src, 1, len, stdin) != len || getchar() != EOF || ferror(stdin)) {
        free(dst);
        free(src);
        return 1;
    }
    uint64_t start = 0;
    for (unsigned i = 0; i < warm + count; i++) {
        if (i == warm) start = now_ns();
        /* Keep every call observable even with link-time optimization. */
        __asm__ volatile("" : : "r"(src) : "memory");
        filters[k](src, dst, w, h);
        __asm__ volatile("" : : "r"(dst) : "memory");
    }
    uint64_t elapsed = now_ns() - start;
    fprintf(stderr, "%" PRIu64 "\n", elapsed);
    int failed = fwrite(dst, 1, len, stdout) != len || fflush(stdout);
    free(dst);
    free(src);
    return failed;
}
