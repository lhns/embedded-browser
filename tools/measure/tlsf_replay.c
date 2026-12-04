/* Replay an `ha-fit` allocation trace (HA_FIT_ALLOC_TRACE, tools/measure/src/alloc.rs) through
   ESP-IDF's TLSF, as Rust's System allocator on riscv32-espidf calls it: malloc and realloc for
   alignments up to 4, else posix_memalign (tlsf_memalign) and, for realloc, allocate, copy and
   free. Reports what the heap holds (TLSF's block sizes and headers), the address space it
   needed (high-water) and the free holes below it (docs/js/compact-arenas.md, device replay).

   Build, 32-bit like the device, with tlsf.c, tlsf.h, tlsf_block_functions.h and
   tlsf_control_functions.h from espressif/tlsf at 2867f68 (ESP-IDF 5.5) in the same folder:
     gcc -m32 -O2 -o replay tlsf_replay.c tlsf.c
   Usage: replay <trace> [K]
   K > 0 models 4 KiB arena pages (alignment 4096) carved from chunks of K pages plus one page
   of slack, allocated with alignment 8; K < 0, from chunks of -K pages aligned to 4096. */
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "tlsf.h"

#define POOL (96u << 20)
static tlsf_t t;
static uintptr_t lo;
static size_t inuse, inuse_max, hiw, nfail;

/* trace pointer -> device pointer, open addressing */
#define HC (1u << 23)
static uint32_t *hk; static void **hv;
static uint32_t hh(uint32_t k) { return (k * 2654435761u) & (HC - 1); }
static void put(uint32_t k, void *v) { uint32_t i = hh(k); while (hk[i] && hk[i] != k) i = (i + 1) & (HC - 1); hk[i] = k; hv[i] = v; }
static void *get(uint32_t k) { uint32_t i = hh(k); while (hk[i]) { if (hk[i] == k) return hv[i]; i = (i + 1) & (HC - 1); } return NULL; }
static void del(uint32_t k)
{
    uint32_t i = hh(k), j;
    while (hk[i] != k) { if (!hk[i]) return; i = (i + 1) & (HC - 1); }
    hk[i] = 0;
    for (j = (i + 1) & (HC - 1); hk[j]; j = (j + 1) & (HC - 1)) { uint32_t k2 = hk[j]; void *v = hv[j]; hk[j] = 0; put(k2, v); }
}

static size_t cost(void *p) { return tlsf_block_size(p) + tlsf_alloc_overhead(); }
static void took(void *p)
{
    inuse += cost(p); if (inuse > inuse_max) inuse_max = inuse;
    uintptr_t e = (uintptr_t)p + tlsf_block_size(p) - lo; if (e > hiw) hiw = e;
}
static void *dev_alloc(size_t size, size_t align)
{
    void *p = (align <= 4 && align <= size) ? tlsf_malloc(t, size) : tlsf_memalign(t, align < 4 ? 4 : align, size);
    if (!p) { nfail++; return NULL; }
    took(p); return p;
}
static void dev_free(void *p) { if (p) { inuse -= cost(p); tlsf_free(t, p); } }

/* page pool (K > 0) */
typedef struct { char *base; uintptr_t first; int n; uint64_t used; } Chunk;
static Chunk ch[8192]; static int nch, K, ALIGNED;
static void *page_alloc(void)
{
    int best = -1;
    for (int i = 0; i < nch; i++)
        if (ch[i].used != (ch[i].n == 64 ? ~0ull : (1ull << ch[i].n) - 1) &&
            (best < 0 || __builtin_popcountll(ch[i].used) > __builtin_popcountll(ch[best].used)))
            best = i;
    if (best < 0) {
        size_t sz = ALIGNED ? (size_t)K * 4096 : (size_t)(K + 1) * 4096;
        char *b = dev_alloc(sz, ALIGNED ? 4096 : 8);
        if (!b) return NULL;
        Chunk c; c.base = b; c.first = ((uintptr_t)b + 4095) & ~(uintptr_t)4095;
        c.n = (int)(((uintptr_t)b + sz - c.first) / 4096); if (c.n > 64) c.n = 64; c.used = 0;
        ch[nch] = c; best = nch++;
    }
    int k = __builtin_ctzll(~ch[best].used);
    ch[best].used |= 1ull << k;
    return (void *)(ch[best].first + (uintptr_t)k * 4096);
}
static void page_free(void *p)
{
    for (int i = 0; i < nch; i++) {
        if ((uintptr_t)p >= ch[i].first && (uintptr_t)p < ch[i].first + (uintptr_t)ch[i].n * 4096) {
            ch[i].used &= ~(1ull << (((uintptr_t)p - ch[i].first) / 4096));
            if (!ch[i].used) { dev_free(ch[i].base); ch[i] = ch[--nch]; }
            return;
        }
    }
}

static size_t free_below, nfree;
static bool walk(void *ptr, size_t size, int used, void *user)
{
    if (!used && (uintptr_t)ptr - lo + size <= hiw) { free_below += size; nfree++; }
    return true;
}

static void report(const char *what)
{
    free_below = nfree = 0;
    tlsf_walk_pool(tlsf_get_pool(t), (tlsf_walker)walk, NULL);
    printf("%s: in use %.2f MB (max %.2f), high-water %.2f MB, free below it %.2f MB in %zu blocks, failed %zu, chunks %d\n",
           what, inuse / 1048576.0, inuse_max / 1048576.0, hiw / 1048576.0, free_below / 1048576.0, nfree, nfail, nch);
}

int main(int argc, char **argv)
{
    FILE *f = fopen(argv[1], "rb");
    K = argc > 2 ? atoi(argv[2]) : 0;
    if (K < 0) { K = -K; ALIGNED = 1; } /* chunks aligned to 4096, no slack */
    hk = calloc(HC, 4); hv = calloc(HC, sizeof(void *));
    void *mem = aligned_alloc(4096, POOL);
    t = tlsf_create_with_pool(mem, POOL, POOL);
    lo = (uintptr_t)tlsf_get_pool(t);
    unsigned char r[17];
    long n = 0;
    while (fread(r, 1, 17, f) == 17) {
        uint32_t v[4]; memcpy(v, r + 1, 16);
        n++;
        switch (r[0]) {
        case 'a': {
            void *p = (K && v[2] == 4096) ? page_alloc() : dev_alloc(v[1], v[2]);
            if (p) put(v[0], p);
            break;
        }
        case 'f': {
            void *p = get(v[0]);
            if (!p) break; /* allocated before the trace started */
            del(v[0]);
            if (K && v[2] == 4096) page_free(p); else dev_free(p);
            break;
        }
        case 'r': {
            void *p = get(v[0]);
            if (!p) break;
            del(v[0]);
            size_t al = v[2];
            void *q;
            if (al <= 4 && al <= v[1]) {
                size_t old = cost(p);
                q = tlsf_realloc(t, p, v[1]);
                if (!q) { nfail++; break; }
                inuse -= old; took(q);
            } else {
                size_t osz = tlsf_block_size(p);
                q = dev_alloc(v[1], al);
                if (!q) break;
                memcpy(q, p, osz < v[1] ? osz : v[1]);
                dev_free(p);
            }
            put(v[3], q);
            break;
        }
        case 'm':
            report("at rest");
            break;
        }
    }
    printf("%ld records, K=%d\n", n, K);
    report("end");
    return 0;
}
