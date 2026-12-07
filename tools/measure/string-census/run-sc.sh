#!/bin/sh
# usage: run-sc.sh <wasm> <entities> <page_heap_mb> <tag> [sc_min_bytes] [trace]
# One ha-fit-run at a fixed budget on a store primed by one uncapped run of the same wasm.
w=$1; e=$2; mb=$3; tag=$4; min=$5; trace=$6
W=/w/ha
cd /w/src/repo
sv=$(basename $w .wasm)
if [ ! -d $W/store-$sv-$e ]; then
  HA_FIT_DATA=$W node tools/measure/wasi-run.mjs $W/$w ha-fit-run --tape /data/e$e.tape \
    --tokens /data/tokens.json --store /data/store-$sv-$e --methods store,intl,idb,strips > $W/prime-$sv-$e.txt 2>&1
fi
rm -rf $W/s-$tag && cp -r $W/store-$sv-$e $W/s-$tag
ENVS="HA_FIT_DATA=$W"
if [ -n "$min" ]; then mkdir -p $W/sc-$tag; ENVS="$ENVS HA_FIT_SC_DIR=/data/sc-$tag HA_FIT_SC_MIN=$min"; fi
if [ -n "$trace" ]; then ENVS="$ENVS HA_FIT_ALLOC_TRACE=/data/t-$tag.bin"; fi
env $ENVS node tools/measure/wasi-run.mjs $W/$w ha-fit-run --tape /data/e$e.tape \
  --tokens /data/tokens.json --store /data/s-$tag --page-heap-mb $mb --methods store,intl,idb,strips > $W/run-$tag.txt 2>&1
echo "exit=$?"
rm -rf $W/s-$tag
grep -E 'ha-fit-result' $W/run-$tag.txt | sed -E 's/ha-fit-result .*(refused=[0-9]+).*(rest=[^ ]+ rest_device=[^ ]+ peak=[^ ]+ peak_device=[^ ]+ js=[^ ]+).*/result \1 \2/'
if [ -n "$trace" ]; then /w/tlsf/replay $W/t-$tag.bin | tail -4; rm -f $W/t-$tag.bin; fi
