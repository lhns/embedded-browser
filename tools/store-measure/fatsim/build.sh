#!/bin/sh
# docs/plat/pack-store.md, section 2: ESP-IDF v5.5.5's FatFS over a counting RAM disk.
# Run in a Linux container: sh build.sh, then
#   ./sim 512 4096 32768 1000 1024 256   # SD: sector, volume MiB, cluster, entries, value bytes, pack MiB
#   ./sim 4096 4 4096 512 1024           # flash tier (wear-levelled FAT)
#   ./simfs ...                          # the same with fast seek
set -e
cd "$(dirname "$0")"
[ -d idf ] || git -c advice.detachedHead=false clone -q --depth 1 --branch v5.5.5 --filter=blob:none --sparse https://github.com/espressif/esp-idf.git idf
git -C idf -c safe.directory="*" sparse-checkout set components/fatfs/src
cp idf/components/fatfs/src/ff.c idf/components/fatfs/src/ff.h idf/components/fatfs/src/ffunicode.c idf/components/fatfs/src/diskio.h .
# The boards' ffconf.h, without locks (FF_FS_REENTRANT only adds them) and FreeRTOS.
sed -e 's/#define FF_FS_REENTRANT\t1/#define FF_FS_REENTRANT\t0/' \
    -e '/freertos\//d' -e 's/#define FF_MULTI_PARTITION\t1/#define FF_MULTI_PARTITION\t0/' \
    idf/components/fatfs/src/ffconf.h > ffconf.h
gcc -O2 -w -o sim sim.c ff.c ffunicode.c
gcc -O2 -w -DFASTSEEK -o simfs sim.c ff.c ffunicode.c
