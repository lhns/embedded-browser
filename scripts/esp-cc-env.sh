# Sourced inside the build containers: compiler and bindgen settings for C libraries that Rust
# crates build with cc-rs and bindgen, outside ESP-IDF's CMake (QuickJS-ng in rquickjs-sys, for the
# boards' js features). All variables are target-specific, so ESP-IDF's CMake (which reads plain
# CFLAGS) never sees them.
# - CC: cc-rs would pick the host cc for these custom-spec targets. On the S3, ESP-IDF's GCC
#   (scripts/xtensa-idf-gcc.sh), not the esp Rust toolchain's newer one.
# - CFLAGS: cc-rs derives -mabi=ilp32 from the triple; the P4 target is hard-float (ilp32f).
#   cc-rs also adds -fPIC: on the P4 its GOT is discarded by the ESP-IDF linker script, and on
#   the S3 it puts QuickJS's constant function tables in .data.rel.ro, i.e. 15 KB of internal
#   DRAM, instead of flash. Xtensa needs -mlongcalls (flash code is out of call8 range).
#   __STDC_NO_ATOMICS__ drops QuickJS's `Atomics` object, whose S32C1I would break on PSRAM
#   (ADR 0007).
# - BINDGEN_EXTRA_CLANG_ARGS: bindgen derives clang triples that clang does not know from the ESP
#   targets and finds no libc headers; point it at the GCC toolchain's newlib sysroot.
if command -v riscv32-esp-elf-gcc >/dev/null; then
  sysroot=$(riscv32-esp-elf-gcc -print-sysroot)
  export CC_riscv32imafc_esp_espidf=riscv32-esp-elf-gcc AR_riscv32imafc_esp_espidf=riscv32-esp-elf-ar
  export CFLAGS_riscv32imafc_esp_espidf="-march=rv32imafc_zicsr_zifencei -mabi=ilp32f -fno-pic"
  export BINDGEN_EXTRA_CLANG_ARGS_riscv32imafc_esp_espidf="--target=riscv32-unknown-elf -march=rv32imafc -mabi=ilp32f --sysroot=$sysroot -isystem $sysroot/include"
fi
if command -v xtensa-esp32s3-elf-gcc >/dev/null; then
  sysroot=$(xtensa-esp32s3-elf-gcc -print-sysroot)
  export CC_xtensa_esp32s3_espidf=xtensa-esp32s3-elf-gcc AR_xtensa_esp32s3_espidf=xtensa-esp32s3-elf-ar
  # The xtensa GCC first on PATH is the esp Rust toolchain's (esp-15.2.0); ESP-IDF builds and
  # links with embuild's (esp-14.2.0). Compile QuickJS with ESP-IDF's, so the firmware has one
  # GCC release (js-defect-s3-gcc-mismatch). The wrapper finds it at compile time: on a cold
  # cache embuild installs it during the same cargo build.
  if [[ ${ESP_IDF_TOOLS_INSTALL_DIR:-} == custom:* ]]; then
    export CC_xtensa_esp32s3_espidf="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/xtensa-idf-gcc.sh"
    echo "esp-cc-env: QuickJS C compiler for the S3: ESP-IDF's xtensa GCC under ${ESP_IDF_TOOLS_INSTALL_DIR#custom:} (via $CC_xtensa_esp32s3_espidf)"
    # bindgen reads the headers of the same toolchain when it is installed already (warm cache);
    # on a cold cache only the esp Rust toolchain's are there yet.
    if idf_sysroot=$(XTENSA_IDF_GCC_NOWAIT=1 "$CC_xtensa_esp32s3_espidf" -print-sysroot 2>/dev/null); then
      sysroot=$idf_sysroot
    else
      echo "esp-cc-env: ESP-IDF's xtensa GCC not installed yet; bindgen uses the esp Rust toolchain's headers"
    fi
    unset idf_sysroot
  fi
  export CFLAGS_xtensa_esp32s3_espidf="-mlongcalls -fno-pic -D__STDC_NO_ATOMICS__=1"
  export BINDGEN_EXTRA_CLANG_ARGS_xtensa_esp32s3_espidf="--target=xtensa-esp-elf -mcpu=esp32s3 --sysroot=$sysroot -isystem $sysroot/include"
fi
unset sysroot
