/* Replays an EB_ALLOC_TRACE file (crates/embedded-browser-js/src/alloc.rs) against
 * ESP-IDF 5.5.5's TLSF (components/heap/tlsf, built -m32), i686 glibc malloc, and the
 * meter's model. Prints a line per mark (heap at rest) and the peak.
 *
 *   replay TRACE p4        rquickjs on riscv32 (8-byte header, size rounded to 8) through
 *                          Rust's System alloc on espidf: align 8 > MIN_ALIGN 4, so
 *                          posix_memalign(8) -> tlsf_memalign; realloc = alloc + free
 *   replay TRACE p4malloc  the same blocks through tlsf_malloc (no aligned path)
 *   replay TRACE glibc     rquickjs on i686 (4-byte header, rounded to 4) through malloc
 *   replay TRACE hist      live histogram of requested sizes at each mark
 *
 * Build (Linux, gcc-multilib): gcc -m32 -O2 -DNDEBUG tlsf-replay.c tlsf.c -I<dir> -o replay, with
 * tlsf.c and its headers from ESP-IDF v5.5.5 components/heap/tlsf (espressif/tlsf 2867f68).
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <malloc.h>
#include "tlsf.h"

#define POOL (768u << 20)
#define HSIZE (1u << 22) /* open-addressing map, host ptr -> slot */

typedef struct { uint32_t key; uint32_t req; void *dev; } ent;
static ent *map;
static uint32_t hslot(uint32_t k) { return (k * 2654435761u) & (HSIZE - 1); }
static ent *find(uint32_t k, int insert) {
    uint32_t i = hslot(k);
    for (;;) {
        if (map[i].key == k) return &map[i];
        if (map[i].key == 0) { if (insert) { map[i].key = k; return &map[i]; } return NULL; }
        i = (i + 1) & (HSIZE - 1);
    }
}
static void erase(uint32_t k) { /* backward-shift deletion */
    uint32_t i = hslot(k);
    while (map[i].key != k) i = (i + 1) & (HSIZE - 1);
    uint32_t j = i;
    for (;;) {
        map[i].key = 0;
        for (;;) {
            j = (j + 1) & (HSIZE - 1);
            if (map[j].key == 0) return;
            uint32_t h = hslot(map[j].key);
            if (i <= j ? (i < h && h <= j) : (i < h || h <= j)) continue;
            break;
        }
        map[i] = map[j];
        i = j;
    }
}

static int mode; /* 0 p4, 1 p4malloc, 2 glibc, 3 hist */
static tlsf_t tl;
static char *pool;
static uint64_t live_n, live_req, meter32, meter_rv, hwm, peak_hwm, peak_used, used, peak_meter_rv;
static uint32_t *hist; /* by requested size, sizes >= HMAX in last bucket */
#define HMAX 65536
static uint64_t big_n, big_req;

static uint32_t r4(uint32_t n) { return (n + 3) & ~3u; }
static uint32_t r8(uint32_t n) { return (n + 7) & ~7u; }

static void *dev_alloc(uint32_t req) {
    if (mode == 2) return malloc(r4(req) + 4);
    if (mode == 3) return (void *)1;
    uint32_t L = r8(req) + 8;
    void *p = mode == 0 ? tlsf_memalign(tl, 8, L) : tlsf_malloc(tl, L);
    if (!p) { fprintf(stderr, "pool exhausted\n"); exit(2); }
    used += tlsf_block_size(p) + 4;
    uint64_t end = (uint64_t)((char *)p - pool) + tlsf_block_size(p);
    if (end > hwm) hwm = end;
    if (hwm > peak_hwm) peak_hwm = hwm;
    if (used > peak_used) peak_used = used;
    return p;
}
static void dev_free(void *p) {
    if (mode == 2) { free(p); return; }
    if (mode == 3) return;
    used -= tlsf_block_size(p) + 4;
    tlsf_free(tl, p);
}
static void count(uint32_t req, int sign) {
    live_n += sign; live_req += sign * (int64_t)req;
    meter32 += sign * (int64_t)(r4(req) + 8);
    meter_rv += sign * (int64_t)(r8(req) + 8);
    if (meter_rv > peak_meter_rv) peak_meter_rv = meter_rv;
    if (mode == 3) {
        if (req < HMAX) hist[req] += sign;
        else { big_n += sign; big_req += sign * (int64_t)req; }
    }
}

/* Free blocks below the high-water mark that the aligned path cannot use. */
static uint64_t frag_n, frag_b, free_n, free_b;
static bool walker(void *ptr, size_t size, int used_, void *user) {
    (void)user;
    if (used_) return true;
    if ((uint64_t)((char *)ptr - pool) >= hwm) return true;
    free_n++; free_b += size + 4;
    if (size < 64) { frag_n++; frag_b += size + 4; }
    return true;
}

static void report(int mark) {
    double MB = 1048576.0;
    printf("mark %d: live %llu blocks, requested %.3f MB, meter i686 %.3f MB, meter riscv32 %.3f MB",
           mark, (unsigned long long)live_n, live_req / MB, meter32 / MB, meter_rv / MB);
    if (mode == 0 || mode == 1) {
        frag_n = frag_b = free_n = free_b = 0;
        tlsf_walk_pool(tlsf_get_pool(tl), walker, NULL);
        printf("; TLSF used %.3f MB, high-water %.3f MB, free below it %.3f MB in %llu blocks (%llu under 64 B: %.3f MB)",
               used / MB, hwm / MB, free_b / MB, (unsigned long long)free_n,
               (unsigned long long)frag_n, frag_b / MB);
    }
    if (mode == 2) {
        struct mallinfo2 mi = mallinfo2();
        printf("; glibc in use %.3f MB (arena %.3f MB)", mi.uordblks / MB, mi.arena / MB);
    }
    printf("\n");
    if (mode == 3) {
        printf("hist %d:", mark);
        for (uint32_t s = 0; s < HMAX; s++) if (hist[s]) printf(" %u:%u", s, hist[s]);
        printf(" big:%llu/%llu\n", (unsigned long long)big_n, (unsigned long long)big_req);
    }
    fflush(stdout);
}

int main(int argc, char **argv) {
    if (argc < 3) return 1;
    mode = !strcmp(argv[2], "p4") ? 0 : !strcmp(argv[2], "p4malloc") ? 1 : !strcmp(argv[2], "glibc") ? 2 : 3;
    FILE *f = fopen(argv[1], "rb");
    if (!f) return 1;
    int w = fgetc(f);
    if (w != 4) { fprintf(stderr, "trace from a %d-byte usize build; want 4\n", w); return 1; }
    map = calloc(HSIZE, sizeof(ent));
    hist = calloc(HMAX, sizeof(uint32_t));
    if (mode <= 1) {
        pool = aligned_alloc(8, POOL);
        tl = tlsf_create_with_pool(pool, POOL, POOL);
        /* Offsets are from the first block TLSF hands out. */
        void *first = tlsf_malloc(tl, 16);
        pool = (char *)first - 8;
        tlsf_free(tl, first);
    }
    int marks = 0, op;
    uint64_t ops = 0;
    static char buf[1 << 20];
    setvbuf(f, buf, _IOFBF, sizeof buf);
    while ((op = fgetc(f)) != EOF) {
        uint32_t a[3];
        int n = op == 'r' ? 3 : 2;
        if (fread(a, 4, n, f) != (size_t)n) break;
        ops++;
        switch (op) {
        case 'a': case 'c': {
            ent *e = find(a[0], 1);
            e->req = a[1]; e->dev = dev_alloc(a[1]); count(a[1], 1);
            break;
        }
        case 'f': {
            ent *e = find(a[0], 0);
            if (!e) break;
            dev_free(e->dev); count(e->req, -1); erase(a[0]);
            break;
        }
        case 'r': {
            ent *e = find(a[0], 0);
            if (!e) break;
            uint32_t old = e->req; void *od = e->dev;
            erase(a[0]);
            void *nd;
            if (mode == 2) nd = realloc(od, r4(a[1]) + 4);
            else { nd = dev_alloc(a[1]); dev_free(od); } /* realloc_fallback: new, then free */
            count(old, -1);
            e = find(a[2], 1); e->req = a[1]; e->dev = nd; count(a[1], 1);
            break;
        }
        case 'm':
            report(++marks);
            break;
        default:
            fprintf(stderr, "bad op %d at %llu\n", op, (unsigned long long)ops);
            return 1;
        }
    }
    printf("end: %llu ops, %d marks, peak meter riscv32 %.3f MB", (unsigned long long)ops, marks, peak_meter_rv / 1048576.0);
    if (mode <= 1) printf(", peak TLSF used %.3f MB, peak high-water %.3f MB", peak_used / 1048576.0, peak_hwm / 1048576.0);
    printf("\n");
    return 0;
}
