# Sourced inside the build containers: compiler and bindgen settings for C libraries that Rust
# crates build with cc-rs and bindgen, outside ESP-IDF's CMake (QuickJS-ng in rquickjs-sys, for the
# boards' js features). All variables are target-specific, so ESP-IDF's CMake (which reads plain
# CFLAGS) never sees them.
# - CC: cc-rs would pick the host cc for these custom-spec targets.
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
  export CFLAGS_xtensa_esp32s3_espidf="-mlongcalls -fno-pic -D__STDC_NO_ATOMICS__=1"
  export BINDGEN_EXTRA_CLANG_ARGS_xtensa_esp32s3_espidf="--target=xtensa-esp-elf -mcpu=esp32s3 --sysroot=$sysroot -isystem $sysroot/include"
fi
unset sysroot
