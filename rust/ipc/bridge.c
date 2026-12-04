/* Linux comparison only. C owns the channel, signals, semaphore and meters.
 * All Rust threads join before run_application returns. */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "app.h"
#include "ppm.h"
#include "resource.h"
#include "timer.h"

atomic_bool g_stop = false;
static options_t opt;
static sigset_t signals;
static sem_t slots;
static ipc_channel_t *channel;
static resource_t resources;
static uint8_t *input;

typedef struct {
    uint32_t size, depth, workers, clients, count, id, filter, warmup, meter, quiet;
} config_t;

extern int run_application(config_t cfg, const uint8_t *input);

int farm_tick(void) { return app_tick(&signals); }
void farm_stop(void) { atomic_store(&g_stop, true); }
int farm_acquire(void) { return app_acquire(&slots); }
int farm_release(void) { return sem_post(&slots); }
uint64_t farm_now(void) { return now_ns(); }
int farm_start(void) { return resource_start(&resources); }
int farm_end(void) { return resource_end(&resources); }

int farm_send(const msg_hdr_t *h, const uint8_t *data)
{
    if (opt.backend->send(channel, h, h->payload_len ? data : NULL) == 0) return 0;
    return errno == EPIPE ? 1 : -1;
}

int farm_recv(msg_hdr_t *h, uint8_t *data, size_t capacity)
{
    return opt.backend->recv(channel, h, data, capacity);
}

int farm_report(uint64_t *rtt, uint64_t first, uint64_t last, const uint8_t *output)
{
    size_t bytes = ipc_payload_size(&opt.ipc);
    if (opt.csv) {
        FILE *f = fopen(opt.csv, "w");
        if (!f) return -1;
        int ok = fprintf(f, "client_id,seq,rtt_ns,payload_bytes\n") >= 0;
        for (uint32_t i = 0; ok && i < opt.count; i++)
            ok = fprintf(f, "%u,%u,%llu,%zu\n", opt.id, opt.warmup+i,
                         (unsigned long long)rtt[i], bytes) >= 0;
        if (fclose(f) || !ok) return -1;
        char path[4096];
        int n = snprintf(path, sizeof path, "%s.cpu.csv", opt.csv);
        if (n < 0 || (size_t)n >= sizeof path || resource_save(&resources, path, first, last))
            return -1;
    }
    if (!opt.no_save) {
        char path[64];
        snprintf(path, sizeof path, "client-%u-input.ppm", opt.id);
        if (ppm_save(path, input, opt.ipc.size, opt.ipc.size)) return -1;
        snprintf(path, sizeof path, "client-%u-output.ppm", opt.id);
        if (ppm_save(path, output, opt.ipc.size, opt.ipc.size)) return -1;
    }
    samples_t samples = {.v=rtt, .n=opt.count, .cap=opt.count};
    stats_report(&samples, (uint64_t)bytes*opt.count, (last-first)/1e9);
    printf("client %u: matched=%u mismatches=0 warmup=%u\n", opt.id, opt.count, opt.warmup);
    return fflush(stdout) || ferror(stdout);
}

int main(int argc, char **argv)
{
    const char *name = strrchr(argv[0], '/');
    int server = !strcmp(name ? name+1 : argv[0], "server");
    int rc = app_options(argc, argv, server, &opt);
    if (rc > 0) return 0;
    if (rc < 0 || opt.inplace_gray || app_signals(&signals)) {
        fprintf(stderr, "invalid options or signals (separate buffers only)\n");
        return 1;
    }
    if (sem_init(&slots, 0, opt.ipc.depth * (server ? SLOT_COUNT : 1))) {
        perror("sem_init");
        return 1;
    }
    rc = 1;
    if (!server && !(input = ppm_gen(opt.ipc.size, opt.ipc.size))) goto finish;
    channel = server ? opt.backend->server_open(opt.key, &opt.ipc)
                     : opt.backend->client_open(opt.key, opt.id, &opt.ipc);
    if (!channel) goto finish;
    config_t cfg = {opt.ipc.size, opt.ipc.depth, opt.workers, opt.clients, opt.count,
                    opt.id, opt.filter, opt.warmup, opt.cpu_csv != NULL, opt.quiet};
    rc = run_application(cfg, input);
    if (server) opt.backend->destroy(channel);
    opt.backend->close(channel);
    if (server && !rc && opt.cpu_csv && resource_save(&resources, opt.cpu_csv, 0, 0)) rc = 1;
finish:
    free(input);
    if (sem_destroy(&slots)) rc = 1;
    if (rc) fprintf(stderr, "Rust %s failed\n", server ? "server" : "client");
    return rc;
}
