#!/bin/sh
# usage: run-oc.sh <wasm> <entities> <page_heap_mb> <tag> [oc_min_bytes]
# One ha-fit-run at a fixed budget on a store primed by one uncapped run of the same wasm, with
# the object census dumped at the peak (each 32 KB of new peak above oc_min_bytes) and at the
# phases (oc-load|push|end|rest.txt). Data in $W (default /data), the repo in $R (default /src).
w=$1; e=$2; mb=$3; tag=$4; min=${5:-0}
W=${W:-/data}; R=${R:-/src}
cd $R
sv=$(basename $w .wasm)
if [ ! -d $W/store-$sv-$e ]; then
  HA_FIT_DATA=$W node --no-warnings --stack-size=8000 tools/measure/wasi-run.mjs $W/$w ha-fit-run \
    --tape /data/e$e.tape --tokens /data/tokens.json --store /data/store-$sv-$e \
    --methods store,intl,idb,strips > $W/prime-$sv-$e.txt 2>&1
fi
rm -rf $W/s-$tag && cp -r $W/store-$sv-$e $W/s-$tag
mkdir -p $W/oc-$tag
HA_FIT_DATA=$W HA_FIT_OC_DIR=/data/oc-$tag HA_FIT_OC_MIN=$min node --no-warnings --stack-size=8000 \
  tools/measure/wasi-run.mjs $W/$w ha-fit-run --tape /data/e$e.tape --tokens /data/tokens.json \
  --store /data/s-$tag --page-heap-mb $mb --methods store,intl,idb,strips > $W/run-$tag.txt 2>&1
echo "exit=$?"
rm -rf $W/s-$tag
grep -E '^ha-fit-result' $W/run-$tag.txt | tr ' ' '\n' | grep -E '^(refused|problems|nodes|peak|rest|js)=' | tr '\n' ' '; echo
grep -c 'ha-fit-oc peak' $W/run-$tag.txt
