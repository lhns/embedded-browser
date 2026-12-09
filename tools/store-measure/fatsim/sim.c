// Replays FolderStore's file-system calls (as Rust std + ESP-IDF's VFS turn them into FatFS
// calls) on ESP-IDF v5.5.5's FatFS over a RAM disk that counts sector reads and writes.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "ff.h"
#include "diskio.h"

static unsigned SS;            // sector size
static unsigned long NSECT;    // sectors
static unsigned char **sect;   // sparse sectors
static unsigned long long rd_calls, rd_sect, wr_calls, wr_sect;

void* ff_memalloc(unsigned n) { return malloc(n); }
void ff_memfree(void* p) { free(p); }
DWORD get_fattime(void) { return ((DWORD)(2026 - 1980) << 25) | (12 << 21) | (8 << 16); }
DSTATUS ff_disk_initialize(BYTE d) { return 0; }
DSTATUS ff_disk_status(BYTE d) { return 0; }
DRESULT ff_disk_read(BYTE d, BYTE* b, LBA_t s, UINT c) {
  rd_calls++; rd_sect += c;
  for (UINT i = 0; i < c; i++) { if (sect[s+i]) memcpy(b + i*SS, sect[s+i], SS); else memset(b + i*SS, 0, SS); }
  return RES_OK;
}
DRESULT ff_disk_write(BYTE d, const BYTE* b, LBA_t s, UINT c) {
  wr_calls++; wr_sect += c;
  for (UINT i = 0; i < c; i++) { if (!sect[s+i]) sect[s+i] = malloc(SS); memcpy(sect[s+i], b + i*SS, SS); }
  return RES_OK;
}
DRESULT ff_disk_ioctl(BYTE d, BYTE cmd, void* b) {
  switch (cmd) {
    case CTRL_SYNC: return RES_OK;
    case GET_SECTOR_COUNT: *(LBA_t*)b = NSECT; return RES_OK;
    case GET_SECTOR_SIZE: *(WORD*)b = SS; return RES_OK;
    case GET_BLOCK_SIZE: *(DWORD*)b = 1; return RES_OK;
    case CTRL_TRIM: return RES_OK;
  }
  return RES_PARERR;
}

static FATFS fs;
static char keybuf[64];
// Keys as the browser makes them: HTTP cache head and body ("<16 hex>.h", ".b", 18 chars),
// compiled code ("jsbc.<32 hex>", 37 chars): one jsbc for every 4 cache files.
static const char* key(unsigned i) {
  unsigned long long h = 0xcbf29ce484222325ULL;
  for (int k = 0; k < 4; k++) { h ^= (i >> (8*k)) & 0xff; h *= 0x100000001b3ULL; }
  if (i % 5 == 4) snprintf(keybuf, sizeof keybuf, "jsbc.%016llx%016llx", h, h * 31);
  else snprintf(keybuf, sizeof keybuf, "%016llx.%c", h ^ (i/5), (i % 2) ? 'b' : 'h');
  return keybuf;
}
static char path[96], tmp[96];
static void P(const char* k) { snprintf(path, sizeof path, "/eb/%s", k); snprintf(tmp, sizeof tmp, "/eb/~%s", k); }

static unsigned char data[32768];
static int write_file(const char* p, unsigned len) {
  FIL f; UINT bw;
  if (f_open(&f, p, FA_CREATE_ALWAYS | FA_WRITE) != FR_OK) return -1;
  f_write(&f, data, 1, &bw);          // class byte
  f_write(&f, data, 12, &bw);         // TieredStore header
  f_write(&f, data, len, &bw);        // value
  return f_close(&f) == FR_OK ? 0 : -1;
}
// FolderStore::put_parts: File::create(tmp), writes, close; rename(tmp, path), and on FAT's
// "exists" remove(path) then rename again.
static int put(const char* k, unsigned len) {
  P(k);
  if (write_file(tmp, len)) return -1;
  if (f_rename(tmp, path) != FR_OK) { f_unlink(path); if (f_rename(tmp, path) != FR_OK) return -2; }
  return 0;
}
// FolderStore::lookup: fs::read (open, fstat, read, close), then touch(): open for write,
// set_modified (unsupported on ESP-IDF: no I/O), close.
static int get(const char* k) {
  FIL f; UINT br; static unsigned char buf[32768 + 64];
  P(k);
  if (f_open(&f, path, FA_READ) != FR_OK) return -1;
  f_read(&f, buf, sizeof buf, &br); f_close(&f);
  if (f_open(&f, path, FA_WRITE | FA_OPEN_EXISTING) == FR_OK) f_close(&f);
  return 0;
}
// Mount: store_plan's dir_bytes (readdir_r + stat each), FolderStore::scan (readdir_r, then
// per file stat (lstat: ESP-IDF's readdir cache is filled by readdir, not readdir_r), open,
// read 1 byte, close), then TieredStore::new's get("tier.seq").
static void mount_scan(int with_dir_bytes) {
  FF_DIR d; FILINFO fi; FILINFO st;
  if (with_dir_bytes) {
    f_opendir(&d, "/eb");
    while (f_readdir(&d, &fi) == FR_OK && fi.fname[0]) { snprintf(path, sizeof path, "/eb/%s", fi.fname); f_stat(path, &st); }
    f_closedir(&d);
  }
  f_opendir(&d, "/eb");
  while (f_readdir(&d, &fi) == FR_OK && fi.fname[0]) {
    snprintf(path, sizeof path, "/eb/%s", fi.fname);
    f_stat(path, &st);
    FIL f; UINT br; unsigned char b;
    if (f_open(&f, path, FA_READ) == FR_OK) { f_read(&f, &b, 1, &br); f_close(&f); }
  }
  f_closedir(&d);
  get("tier.seq");
}

static void reset(void) { rd_calls = rd_sect = wr_calls = wr_sect = 0; }
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec * 1e-9; }
static void report(const char* what, unsigned ops, double secs) {
  printf("  %-34s reads %9.1f sectors/op (%llu calls total)  writes %7.1f sectors/op  host CPU %8.3f ms/op\n",
         what, (double)rd_sect / ops, rd_calls, (double)wr_sect / ops, secs * 1e3 / ops);
}

int main(int argc, char** argv) {
  // argv: sector size, volume MiB, cluster bytes, entries, value bytes
  SS = atoi(argv[1]); unsigned long mib = atol(argv[2]); unsigned au = atoi(argv[3]);
  unsigned n = atoi(argv[4]); unsigned vlen = atoi(argv[5]);
  NSECT = (unsigned long)((unsigned long long)mib * 1024 * 1024 / SS);
  sect = calloc(NSECT, sizeof *sect);
  static BYTE work[FF_MAX_SS * 4];
  MKFS_PARM opt = { (BYTE)(SS == 512 ? FM_FAT32 : FM_ANY), 0, 0, 0, au };
  if (f_mkfs("", &opt, work, sizeof work) != FR_OK) { puts("mkfs failed"); return 1; }
  if (f_mount(&fs, "", 1) != FR_OK) { puts("mount failed"); return 1; }
  f_mkdir("/eb");
  for (unsigned i = 0; i < sizeof data; i++) data[i] = (unsigned char)(i * 31);
  put("tier.seq", 8);
  for (unsigned i = 0; i < n; i++) if (put(key(i), vlen)) { printf("put %u failed\n", i); return 1; }
  printf("FAT%d, sector %u B, cluster %u B, %u entries of %u B, volume %lu MiB\n", fs.fs_type == FS_FAT32 ? 32 : fs.fs_type == FS_FAT16 ? 16 : 12, SS, fs.csize * SS, n, vlen, mib);
  // remount: empties FatFS's window
  f_mount(0, "", 0); f_mount(&fs, "", 1);
  double t;
  reset(); t = now(); mount_scan(SS == 512); report(SS == 512 ? "mount (dir_bytes + scan)" : "mount (scan)", 1, now() - t);
  reset(); t = now(); mount_scan(0); report("  of which FolderStore::scan", 1, now() - t);
  unsigned ops = 200;
  reset(); t = now(); for (unsigned i = 0; i < ops; i++) get(key((i * 7919) % n)); report("get (random existing key)", ops, now() - t);
  reset(); t = now(); for (unsigned i = 0; i < ops; i++) { FIL f; P(key(n + 100000 + i)); f_open(&f, path, FA_READ); } report("get (missing key)", ops, now() - t);
  reset(); t = now(); for (unsigned i = 0; i < ops; i++) put(key((i * 7919) % n), vlen); report("put (replace existing key)", ops, now() - t);
  reset(); t = now(); for (unsigned i = 0; i < ops; i++) put(key(n + i), vlen); report("put (new key)", ops, now() - t);
  // directory size
  FF_DIR d; FILINFO fi; unsigned cnt = 0; f_opendir(&d, "/eb"); while (f_readdir(&d, &fi) == FR_OK && fi.fname[0]) cnt++; f_closedir(&d);
  printf("  files in /eb: %u\n", cnt);
  unsigned long packmb = argc > 6 ? atol(argv[6]) : 0;
  if (packmb) {
    FIL p; UINT bw; static unsigned char buf[32768];
    f_open(&p, "/pack", FA_CREATE_ALWAYS | FA_WRITE | FA_READ);
    unsigned long long target = (unsigned long long)packmb << 20, at = 0;
    while (at < target) { f_write(&p, data, sizeof data, &bw); if (!bw) break; at += bw; }
    f_sync(&p);
    reset(); t = now();
    for (unsigned i = 0; i < ops; i++) { unsigned long long off = ((unsigned long long)(i * 2654435761u) % (target - 4096)); f_lseek(&p, off); f_read(&p, buf, 3072, &bw); }
    report("pack get 3 KB (random offset)", ops, now() - t);
#if FF_USE_FASTSEEK
    {
      // A sealed segment opened read-only with a link map (ESP-IDF's VFS does this for
      // read-only opens when CONFIG_FATFS_USE_FASTSEEK is set).
      FIL r; static DWORD clmt[256]; static unsigned char buf2[32768];
      f_open(&r, "/pack", FA_READ);
      clmt[0] = 256; r.cltbl = clmt;
      reset(); t = now();
      FRESULT fr = f_lseek(&r, CREATE_LINKMAP);
      report("fast seek: build link map", 1, now() - t);
      printf("  link map %s, %lu DWORDs\n", fr == FR_OK ? "ok" : "too small", (unsigned long)clmt[0]);
      reset(); t = now();
      for (unsigned i = 0; i < ops; i++) { unsigned long long off = ((unsigned long long)(i * 2654435761u) % (target - 4096)); f_lseek(&r, off); f_read(&r, buf2, 3072, &bw); }
      report("pack get 3 KB, fast seek", ops, now() - t);
      f_close(&r);
    }
#endif
    reset(); t = now();
    for (unsigned i = 0; i < ops; i++) { f_lseek(&p, f_size(&p)); f_write(&p, data, 3072 + 12, &bw); f_sync(&p); }
    report("pack append 3 KB + f_sync", ops, now() - t);
    { FIL ix; f_open(&ix, "/index", FA_CREATE_ALWAYS | FA_WRITE | FA_READ); static unsigned char ib[24 * 4096]; f_write(&ix, ib, 24 * n, &bw); f_close(&ix); }
    reset(); t = now();
    { FIL ix; f_open(&ix, "/index", FA_READ); static unsigned char ib[24 * 4096]; f_read(&ix, ib, 24 * n, &bw); f_close(&ix); }
    report("read a 24 B/entry index file", 1, now() - t);
    f_close(&p);
    printf("  pack %lu MiB\n", packmb);
  }
  return 0;
}
